mod connector_support;
mod remote_derived_support;
mod support;

use prost::{Message, Name};
use remote_derived_support::{Fixture, world};
use std::sync::Arc;
use support::wire::{ask, refuse};
use support::{Client, text, units};
use ycoding_core::{
    resources::{
        agent, attachment_store,
        catalog::{Catalog, ProviderRecord},
        command, model,
    },
    session::{compaction_policy, generate, runner, skill, store::Service},
    tools::{policy::helper, registry::Registry},
    ycoding_schema::{
        DomainDecode, DomainEncode, JsonValue, LosslessString, ObjectEncoder, parse_json, session,
        session_skill_status, skill as skill_schema,
    },
};
use ycoding_protocol::v5;

fn scope(id: &str) -> v5::Scope {
    support::session_scope(id)
}
fn sid(id: &str) -> session::Id {
    session::Id::new(id).unwrap()
}

async fn pending_user(client: &mut Client, session: &str, input: &str) -> v5::SessionPendingUser {
    let list: v5::SessionPendingListResult = ask(
        client,
        "session.pending.list",
        scope(session),
        v5::SessionPendingListRequest {
            include_edit_revision: Some(true),
            params: v5::SessionPendingListRequestParams {
                session_id: text(session),
            },
        },
    )
    .await;
    let mut matches = list.data.items.into_iter().filter_map(|item| {
        let Some(v5::session_pending_info::Kind::Value1(user)) = item.kind else {
            return None;
        };
        (units(&user.id) == input).then_some(user)
    });
    let user = matches.next().expect("admitted command in pending list");
    assert!(matches.next().is_none());
    user
}

struct Skills(Vec<skill_schema::Info>);
impl skill::Resolver for Skills {
    fn list(&self) -> skill::SkillsFuture<'_> {
        Box::pin(async move { Ok(self.0.clone()) })
    }
    fn instructions<'a>(&'a self, info: &'a skill_schema::Info) -> skill::InstructionsFuture<'a> {
        Box::pin(async move { Ok(info.content.clone()) })
    }
}

async fn fixture(endpoint: &str) -> Fixture {
    fixture_with_runner_store(endpoint, world().store.clone()).await
}

async fn fixture_with_runner_store(
    endpoint: &str,
    store: ycoding_core::ycoding_store::Client,
) -> Fixture {
    fixture_with_code_context(endpoint, store, 4096).await
}

async fn fixture_with_code_context(
    endpoint: &str,
    store: ycoding_core::ycoding_store::Client,
    code_context: u32,
) -> Fixture {
    let mut fixture = Fixture::new().await;
    let provider = ycoding_core::ycoding_schema::provider::Info::decode(
        &parse_json(&format!(
            r#"{{"id":"fixture","integrationID":"{}","name":"Fixture","package":"@ycoding-ai/ai/providers/openai-compatible"}}"#,
            fixture.integration
        ))
        .unwrap(),
    )
    .unwrap();
    let info = |name: &str, context| {
        ycoding_core::ycoding_schema::model::Info::decode(&parse_json(&format!(r#"{{"id":"{name}","modelID":"{name}","providerID":"fixture","name":"Fixture","package":"@ycoding-ai/ai/providers/openai-compatible","capabilities":{{"tools":true,"input":["text"],"output":["text"]}},"variants":[],"time":{{"released":1}},"cost":[],"status":"active","enabled":true,"limit":{{"context":{context},"output":96}}}}"#)).unwrap()).unwrap()
    };
    let mut catalog = Catalog::default();
    let mut unsupported = info("unsupported", 4096);
    unsupported.package = Some("@fixture/unsupported".into());
    catalog.providers = vec![ProviderRecord {
        provider,
        models: vec![
            info("code", code_context),
            info("large", 32000),
            info("small", 128),
            info("tiny", 64),
            unsupported,
        ],
        environment: vec![],
    }];
    catalog
        .configure(&[parse_json(&format!(
            r#"{{"providers":{{"fixture":{{"settings":{{"apiKey":"fixture","baseURL":"{endpoint}"}}}}}}}}"#
        ))
        .unwrap()])
        .unwrap();
    let models = Arc::new(model::Resolver::new(catalog));
    let mut reviewer = agent::empty("reviewer".into());
    reviewer.mode = "subagent".into();
    let agents =
        ycoding_core::resources::domain_state::DomainState::new(agent::Service::new(vec![
            agent::empty("build".into()),
            reviewer,
        ]));
    let services = world()
        .core
        .locations
        .session(&sid(&fixture.root))
        .unwrap()
        .1;
    let attachments =
        Arc::new(attachment_store::Store::new(fixture.path.join("attachments")).unwrap());
    let roots = ycoding_core::resources::config::Roots::development(&fixture.path).unwrap();
    let policy = compaction_policy::resolve(&[compaction_policy::Info {
        context_safety_margin_tokens: Some(64),
        ..Default::default()
    }]);
    let clock: Arc<dyn runner::Clock> = Arc::new(runner::WallClock);
    let runner = runner::Local::new(runner::Services {
        generation: ycoding_core::generation_activity::Service::new(clock.now(), clock.nanos()),
        snapshots: None,
        configuration: None,
        image_analyzer: None,
        extensions: Vec::new(),
        session_tools: None,
        store: Service::new(store),
        events: world().core.events.clone(),
        location: ycoding_core::ycoding_schema::location::Ref {
            directory: services.info.directory.clone(),
            workspace_id: None,
        },
        models: models.clone(),
        agents: agents.clone(),
        credentials: world().core.credentials.clone(),
        tools: Arc::new(Registry::new(
            Arc::new(ycoding_core::resources::tool_output_store::Store::new(
                &roots,
            )),
            None,
            Default::default(),
            Arc::new(|left, right| left.cmp(right)),
        )),
        attachments: attachments.clone(),
        instructions: vec![],
        analysis: None,
        clock,
        executor: Arc::new(ycoding_core::ycoding_ai::route::Executor::new(
            ycoding_core::ycoding_ai::route::Executor::http_client().unwrap(),
        )),
        compaction: policy,
        guardrails: services.guardrails.clone(),
        helpers: helper::Settings::default(),
        claude: None,
        auth: None,
        skill_resolver: Some(Arc::new(Skills(
            [("audit", vec!["review"]), ("review", vec![])]
                .into_iter()
                .map(|(id, conflicts)| {
                    skill_schema::Info::decode(
                        &ObjectEncoder::new()
                            .field("id", id)
                            .field("name", id)
                            .field("content", id)
                            .field(
                                "location",
                                format!("{}/skills/{id}/SKILL.md", fixture.directory).as_str(),
                            )
                            .field(
                                "conflicts",
                                &ObjectEncoder::new()
                                    .field(
                                        "skills",
                                        &conflicts
                                            .into_iter()
                                            .map(LosslessString::from)
                                            .collect::<Vec<_>>(),
                                    )
                                    .field("instructions", &Vec::<LosslessString>::new())
                                    .finish(),
                            )
                            .finish(),
                    )
                    .unwrap()
                })
                .collect(),
        ))),
    });
    let generate_models = Arc::new(helper::Models {
        standalone: None,
        models: models.clone(),
        credentials: world().core.credentials.clone(),
        auth: Default::default(),
        claude: None,
        store: Service::new(world().store.clone()),
        settings: helper::Settings::default(),
    });
    let generation = Arc::new(generate::Service {
        store: Service::new(world().store.clone()),
        location: runner.location().clone(),
        agents: agents.clone(),
        models: generate_models,
        executor: Arc::new(ycoding_core::ycoding_ai::route::Executor::new(
            ycoding_core::ycoding_ai::route::Executor::http_client().unwrap(),
        )),
        attachments,
        instructions: vec![],
        instruction_context: None,
        refresh: None,
        extensions: vec![],
    });
    let locations = world().core.locations.clone();
    fixture.catalogs.session = Some(ycoding_runtime::SessionServices {
        runner,
        generate: generation,
        destination: Some(ycoding_runtime::DestinationServices {
            resolve: Arc::new(move |target| {
                let locations = locations.clone();
                Box::pin(async move {
                    locations
                        .location(
                            target.directory.as_lossless(),
                            target.workspace_id.as_ref().map(|id| id.as_lossless()),
                        )
                        .map(|location| location.info.clone())
                        .map_err(|error| format!("{error:?}"))
                })
            }),
            invalidate: Arc::new(|_| Box::pin(async { Ok(()) })),
        }),
    });
    fixture.catalogs.models = models.clone();
    fixture.catalogs.agents = agents.clone();
    fixture.catalogs.generate = Arc::new(ycoding_core::resources::generate::Service {
        models,
        credentials: world().core.credentials.clone(),
        integrations: fixture.registry.clone(),
        executor: Arc::new(ycoding_core::resources::generate::Executor::new(
            ycoding_core::resources::generate::Executor::http_client().unwrap(),
        )),
    });
    let mut commands = command::Service::default();
    commands.update("review".into(), |command| {
        command.template = "Review $1".into();
    });
    fixture.catalogs.commands = ycoding_core::resources::domain_state::DomainState::new(commands);
    fixture
}

async fn open(fixture: &Fixture) -> (ycoding_runtime::Server, Client) {
    let server = support::start(
        fixture.environment(true).services.clone(),
        ycoding_runtime::standard().unwrap(),
    )
    .await;
    let client = Client::open(server.address(), &[]).await.unwrap();
    (server, client)
}

#[cfg(unix)]
mod live_decision {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use ycoding_core::{
        exec::timeout, remote::Device, session::autonomy,
        tools::builtin::antigravity::CatalogSource, tools::context::policy::LeafPolicy,
    };
    use ycoding_protocol::connection::Budgets;
    use ycoding_runtime::connector::{Connector, Control, Settings, State};

    async fn preflight() -> Fixture {
        let mut f = fixture("http://127.0.0.1:1").await;
        let executable = f.path.join("agy");
        std::fs::write(
            &executable,
            include_str!("../../core/tests/fixtures/antigravity/acp.sh"),
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let (_, location) = world().core.locations.session(&sid(&f.root)).unwrap();
        let host = runner::AntigravityHost::new(
            CatalogSource::new(Some(executable.clone()), Some(f.path.clone())),
            Some(executable),
            LeafPolicy {
                permissions: location.permissions.clone(),
                guardrails: location.guardrails.clone(),
            },
            autonomy::Service::new(world().store.clone()),
        );
        let mut session = f.catalogs.session.take().unwrap();
        session.runner = session.runner.with_antigravity(host);
        f.catalogs.session = Some(session);
        remote_derived_support::message(
            &f.root,
            "prior",
            "user",
            2,
            r#"{"text":"Completed prompt","time":{"created":2,"consumed":2}}"#,
        )
        .await;
        remote_derived_support::settle_views().await;
        f
    }

    fn switch(id: &str, provider: &str, model: &str) -> Vec<u8> {
        v5::SessionSwitchModelRequest {
            params: v5::SessionSwitchModelRequestParams {
                session_id: text(id),
            },
            payload: v5::SessionSwitchModelRequestPayload {
                model: Some(v5::ModelRef {
                    provider_id: text(provider),
                    id: text(model),
                    profile: None,
                    variant: (provider == "antigravity").then(|| text("low")),
                }),
            },
        }
        .encode_to_vec()
    }

    async fn pending_shell(id: &str) -> v5::LosslessString {
        let session = sid(id);
        let (_, location) = world().core.locations.session(&session).unwrap();
        timeout(support::WAIT, async {
            loop {
                let requests = location.permissions.for_session(&session);
                if let [request] = requests.as_slice() {
                    assert_eq!(request.action.as_str(), Some("shell"));
                    let resource = request.resources[0].as_str().unwrap();
                    assert!(
                        resource
                            .split_whitespace()
                            .next()
                            .unwrap()
                            .ends_with("/agy")
                    );
                    return text(request.id.as_lossless().as_str().unwrap());
                }
                ycoding_core::exec::yield_now().await;
            }
        })
        .await
        .expect("switch did not reach the permission owner")
    }

    fn finished(id: &str) {
        let session = sid(id);
        let (_, location) = world().core.locations.session(&session).unwrap();
        assert!(location.permissions.for_session(&session).is_empty());
        let model = world()
            .core
            .sessions
            .get(&session)
            .unwrap()
            .unwrap()
            .model
            .unwrap();
        assert_eq!(model.id.as_str(), Some("large"));
    }

    fn reply(id: &str, request_id: v5::LosslessString, choice: v5::PermissionReply) -> Vec<u8> {
        v5::SessionPermissionReplyRequest {
            params: v5::SessionPermissionReplyRequestParams {
                session_id: text(id),
                request_id,
            },
            payload: v5::SessionPermissionReplyRequestPayload {
                reply: choice as i32,
                message: None,
            },
        }
        .encode_to_vec()
    }

    #[compio::test]
    async fn preflight_approvals_release_only_the_selected_action_and_scope() {
        use ycoding_core::tools::policy::Effect;
        for (choice, expected) in [
            (v5::PermissionReply::Once, Effect::Ask),
            (v5::PermissionReply::Always, Effect::Allow),
        ] {
            let f = preflight().await;
            let id = &f.root;
            let (server, mut client) = open(&f).await;
            let switch_id = client
                .send(
                    "session.switchModel",
                    scope(id),
                    switch(id, "antigravity", "gemini-4-neon"),
                )
                .await;
            let grant = pending_shell(id).await;
            let launches = f.path.join("launches");
            let session = sid(id);
            let (_, location) = world().core.locations.session(&session).unwrap();
            let permission = location.permissions.for_session(&session).pop().unwrap();
            assert_eq!(permission.resources.len(), 1);
            let resource = &permission.resources[0];
            assert!(
                resource
                    .as_str()
                    .unwrap()
                    .starts_with(&format!("{} --settings ", f.path.join("agy").display()))
            );
            assert_eq!(std::fs::read_to_string(&launches).unwrap(), "launched\n");
            let payload = reply(id, grant.clone(), choice);
            let _: v5::SessionPermissionReplyResult = support::success(
                client
                    .call("session.permission.reply", scope(id), payload.clone())
                    .await,
            );
            let _: v5::SessionSwitchModelResult = support::success(client.settle(&switch_id).await);
            assert_eq!(
                support::rejected(
                    client
                        .call("session.permission.reply", scope(id), payload)
                        .await
                )
                .type_name,
                v5::PermissionNotFoundError::full_name()
            );
            let effect = |action: &str, path: &str| {
                location
                    .permissions
                    .evaluate_effective(
                        &session,
                        Some(&"build".into()),
                        &action.into(),
                        &path.into(),
                    )
                    .unwrap()
            };
            assert_eq!(effect("shell", resource.as_str().unwrap()), expected);
            assert_eq!(
                effect("shell", f.path.join("other").to_str().unwrap()),
                Effect::Ask
            );
            assert_eq!(
                effect("sandbox_escalation", f.path.join("agy").to_str().unwrap()),
                Effect::Ask
            );
            assert!(location.permissions.for_session(&session).is_empty());
            assert_eq!(
                std::fs::read_to_string(launches).unwrap(),
                "launched\nlaunched\n"
            );
            drop(client);
            server.shutdown().await.unwrap();
            f.close().await;
        }
    }

    #[compio::test]
    async fn local_rejection_unblocks_preflight_before_the_next_ordinary_write() {
        let f = preflight().await;
        let id = &f.root;
        let (server, mut client) = open(&f).await;
        let first = client
            .send(
                "session.switchModel",
                scope(id),
                switch(id, "antigravity", "gemini-4-neon"),
            )
            .await;
        let request_id = pending_shell(id).await;
        let next = client
            .send(
                "session.switchModel",
                scope(id),
                switch(id, "fixture", "large"),
            )
            .await;
        let reject = |request_id| {
            v5::SessionPermissionRejectRequest {
                params: v5::SessionPermissionRejectRequestParams {
                    session_id: text(id),
                    request_id,
                },
                payload: Default::default(),
            }
            .encode_to_vec()
        };
        let decision = client
            .send(
                "session.permission.reject",
                scope(id),
                reject(request_id.clone()),
            )
            .await;
        let _: v5::SessionPermissionRejectResult = support::success(
            timeout(support::WAIT, client.settle(&decision))
                .await
                .expect("decision queued behind its own switch"),
        );
        let (refused, first_ordinal) = client.settle_held(&first).await;
        assert_eq!(
            support::rejected(refused).type_name,
            v5::InvalidRequestError::full_name()
        );
        let (selected, next_ordinal) = client.settle_held(&next).await;
        let _: v5::SessionSwitchModelResult = support::success(selected);
        assert!(first_ordinal < next_ordinal);
        assert_eq!(
            support::rejected(
                client
                    .call("session.permission.reject", scope(id), reject(request_id))
                    .await
            )
            .type_name,
            v5::PermissionNotFoundError::full_name()
        );
        assert_eq!(
            std::fs::read_to_string(f.path.join("launches")).unwrap(),
            "launched\n"
        );
        finished(id);
        drop(client);
        server.shutdown().await.unwrap();
        f.close().await;
    }

    #[compio::test]
    async fn connector_reply_unblocks_preflight_before_the_next_ordinary_write() {
        let f = preflight().await;
        let id = &f.root;
        let mut relay = connector_support::Relay::start(5, false, Budgets::default()).await;
        let control = Control::load(
            Arc::new(remote_derived_support::Saved(false.into())),
            Device::new(&f.path.join("device")).unwrap(),
        )
        .await;
        let connector = Connector::start(
            control.clone(),
            Settings::new(Arc::new(remote_derived_support::Access(relay.origin()))),
            f.environment(true),
            Arc::new(ycoding_runtime::standard().unwrap()),
        )
        .unwrap();
        control.set(true).await.unwrap();
        let opening = relay.opening().await;
        timeout(
            support::WAIT,
            control
                .observe()
                .wait_for(|(_, value)| value.state == State::On),
        )
        .await
        .unwrap()
        .unwrap();
        let send = |name, payload| {
            opening.request(support::operation(name).operation_id, scope(id), payload)
        };
        let first = send(
            "session.switchModel",
            switch(id, "antigravity", "gemini-4-neon"),
        )
        .await;
        let request_id = pending_shell(id).await;
        let next = send("session.switchModel", switch(id, "fixture", "large")).await;
        let reply = reply(id, request_id, v5::PermissionReply::Reject);
        let decision = send("session.permission.reply", reply).await;
        let mut expected = std::collections::BTreeMap::from([
            (first.clone(), v5::InvalidRequestError::full_name()),
            (next.clone(), v5::SessionSwitchModelResult::full_name()),
            (decision, v5::SessionPermissionReplyResult::full_name()),
        ]);
        timeout(support::WAIT, async {
            while !expected.is_empty() {
                let frame = relay
                    .matching(opening.generation, |frame| {
                        matches!(frame.body, Some(v5::frame::Body::Result(_)))
                    })
                    .await;
                let Some(v5::frame::Body::Result(result)) = frame.body else {
                    unreachable!()
                };
                let payload = match result.outcome.unwrap() {
                    v5::result::Outcome::Error(error) if result.request_id == first => error,
                    v5::result::Outcome::Success(value) if result.request_id != first => value,
                    _ => panic!("unexpected settlement for {}", result.request_id),
                };
                assert_eq!(
                    expected.remove(&result.request_id).unwrap(),
                    payload.type_name
                );
                if result.request_id == next {
                    assert!(!expected.contains_key(&first));
                }
            }
        })
        .await
        .expect("connector decision queued behind its own switch");
        assert_eq!(
            std::fs::read_to_string(f.path.join("launches")).unwrap(),
            "launched\n"
        );
        finished(id);
        assert_eq!(relay.upgrades(), 1);
        connector.shutdown().await.unwrap();
        relay.shutdown().await;
        f.close().await;
    }
}

#[compio::test]
async fn session_create_binds_profiles_inherits_accounts_and_rejects_unavailable_profiles() {
    let fixture = fixture("http://127.0.0.1:1").await;
    let credentials = &world().core.credentials;
    let key = || {
        ycoding_core::ycoding_store::resources::Secret::new(
            parse_json(r#"{"type":"key","key":"synthetic-create-key"}"#).unwrap(),
        )
        .unwrap()
    };
    let selected = credentials
        .create(
            "cred_create_work".into(),
            fixture.integration.as_str().into(),
            Some("create-work".into()),
            key(),
            1,
        )
        .await
        .unwrap();
    let default = credentials
        .create(
            "cred_create_default".into(),
            fixture.integration.as_str().into(),
            Some("create-default".into()),
            key(),
            2,
        )
        .await
        .unwrap();
    credentials
        .create(
            "cred_create_foreign".into(),
            "another-integration".into(),
            Some("create-foreign".into()),
            key(),
            3,
        )
        .await
        .unwrap();
    let (server, mut client) = open(&fixture).await;
    let create = |id: &str, parent: Option<&str>, profile: Option<&str>| v5::SessionCreateRequest {
        payload: v5::SessionCreateRequestPayload {
            id: Some(text(id)),
            parent_id: parent.map(text),
            agent: None,
            model: parent.is_none().then(|| v5::ModelRef {
                provider_id: text("fixture"),
                id: text("code"),
                variant: None,
                profile: profile.map(text),
            }),
            location: None,
            title: None,
            scope: None,
        },
    };
    let scope = support::wire::location_scope(&fixture.directory);
    let created: v5::SessionCreateResult = ask(
        &mut client,
        "session.create",
        scope.clone(),
        create("ses_profile_create", None, Some("create-work")),
    )
    .await;
    assert_eq!(
        created
            .data
            .model
            .as_ref()
            .unwrap()
            .profile
            .as_ref()
            .map(units),
        Some("create-work".into())
    );
    let binding = world()
        .core
        .sessions
        .profile_binding(&sid("ses_profile_create"))
        .unwrap()
        .unwrap();
    assert_eq!(binding.credential_id.0, *selected.id());
    assert_eq!(
        binding.account_generation.get(),
        selected.account_generation()
    );
    assert_eq!(
        credentials
            .active(&fixture.integration.as_str().into())
            .unwrap()
            .unwrap()
            .id(),
        default.id()
    );
    assert!(
        world()
            .core
            .sessions
            .pending_list(&sid("ses_profile_create"))
            .unwrap()
            .is_empty()
    );
    assert!(
        world()
            .core
            .sessions
            .context(&sid("ses_profile_create"))
            .unwrap()
            .is_empty()
    );

    let inherited: v5::SessionCreateResult = ask(
        &mut client,
        "session.create",
        support::wire::location_scope("/unused"),
        create("ses_profile_inherited", Some("ses_profile_create"), None),
    )
    .await;
    assert_eq!(inherited.data.model, created.data.model);
    assert_eq!(inherited.data.location, created.data.location);
    assert_eq!(
        world()
            .core
            .sessions
            .profile_binding(&sid("ses_profile_inherited"))
            .unwrap(),
        Some(binding.clone())
    );
    for (id, profile) in [
        ("ses_profile_unknown", "create-missing"),
        ("ses_profile_foreign", "create-foreign"),
    ] {
        let error: v5::InvalidRequestError = refuse(
            &mut client,
            "session.create",
            scope.clone(),
            create(id, None, Some(profile)),
        )
        .await;
        assert_eq!(
            error.field.as_ref().map(units).as_deref(),
            Some("model.profile")
        );
        assert_eq!(
            units(&error.message),
            "Selected model profile is unavailable. Reconnect or select the profile again."
        );
        assert!(world().core.sessions.get(&sid(id)).unwrap().is_none());
        assert_eq!(
            ycoding_core::ycoding_store::session::latest_sequence(
                &world().store.snapshot().unwrap(),
                sid(id).as_lossless()
            )
            .unwrap(),
            -1
        );
    }
    let unprofiled: v5::SessionCreateResult = ask(
        &mut client,
        "session.create",
        scope.clone(),
        create("ses_profile_absent", None, None),
    )
    .await;
    assert!(unprofiled.data.model.unwrap().profile.is_none());
    assert!(
        world()
            .core
            .sessions
            .profile_binding(&sid("ses_profile_absent"))
            .unwrap()
            .is_none()
    );

    credentials
        .create(
            "cred_create_replacement".into(),
            fixture.integration.as_str().into(),
            Some("create-work".into()),
            key(),
            4,
        )
        .await
        .unwrap();
    let adopted: v5::SessionCreateResult = ask(
        &mut client,
        "session.create",
        scope.clone(),
        create("ses_profile_create", None, Some("create-missing")),
    )
    .await;
    assert_eq!(adopted, created);
    assert_eq!(
        world()
            .core
            .sessions
            .profile_binding(&sid("ses_profile_create"))
            .unwrap(),
        Some(binding)
    );
    let error: v5::InvalidRequestError = refuse(
        &mut client,
        "session.create",
        scope,
        create(
            "ses_profile_replaced_child",
            Some("ses_profile_create"),
            None,
        ),
    )
    .await;
    assert_eq!(
        error.field.as_ref().map(units).as_deref(),
        Some("model.profile")
    );
    assert!(
        world()
            .core
            .sessions
            .get(&sid("ses_profile_replaced_child"))
            .unwrap()
            .is_none()
    );
    server.shutdown().await.unwrap();
    fixture.close().await;
}

const ANSWER: &str = r#"{"agent":"build","model":{"id":"large","providerID":"fixture"},"content":[{"type":"text","id":"answer","text":"Done"}],"finish":"stop","time":{"created":11,"completed":11}}"#;

async fn select_large_model(id: &str) {
    let owner = sid(id);
    let sessions = &world().core.sessions;
    sessions
        .publish(ycoding_core::ycoding_store::session::NewEvent {
            id: format!("evt_model_{id}").into(),
            aggregate_id: owner.as_lossless().clone(),
            created: 1,
            type_: "session.model.selected.1".into(),
            data: ObjectEncoder::new()
                .field("sessionID", &owner)
                .field(
                    "model",
                    &parse_json(r#"{"providerID":"fixture","id":"large"}"#).unwrap(),
                )
                .finish(),
        })
        .await
        .unwrap();
}

async fn shell_history(id: &str) {
    select_large_model(id).await;
    let output = "context ".repeat(2000);
    remote_derived_support::message(id, "complete", "shell", 10,
        &format!(r#"{{"shellID":"sh_first","command":"printf context","status":"exited","exit":0,"time":{{"created":9,"completed":10}},"output":{{"output":"{output}","size":{size},"cursor":{size},"truncated":false}}}}"#, size=output.len()),
    ).await;
}

#[compio::test]
async fn session_skills_accepts_first_compaction_of_a_shell_only_root() {
    let read = world().store.read_statement(usize::MAX);
    let target = fixture_with_runner_store("http://127.0.0.1:1", read.client().clone()).await;
    let id = &target.root;
    shell_history(id).await;
    assert_empty_skills_after_compaction(&target, id, &read, &format!("msg_{id}_complete")).await;
    target.close().await;
}

#[compio::test]
async fn session_skills_accepts_compacted_fork_with_empty_inherited_instructions() {
    use ycoding_core::ycoding_schema::session_message;
    use ycoding_core::ycoding_store::{KeyPart, session::TranscriptEpochTable, tuple_key};

    let read = world().store.read_statement(usize::MAX);
    let target = fixture_with_runner_store("http://127.0.0.1:1", read.client().clone()).await;
    let parent = &target.root;
    shell_history(parent).await;
    let (server, mut client) = open(&target).await;
    let forked: v5::SessionForkResult = ask(
        &mut client,
        "session.fork",
        scope(parent),
        v5::SessionForkRequest {
            params: v5::SessionForkRequestParams {
                session_id: text(parent),
            },
            payload: v5::SessionForkRequestPayload { message_id: None },
        },
    )
    .await;
    drop(client);
    server.shutdown().await.unwrap();
    let child = units(&forked.data.id);
    let owner = sid(&child);
    let key = tuple_key(&[KeyPart::String(owner.as_lossless())]);
    let epoch = || {
        world()
            .store
            .snapshot()
            .unwrap()
            .get::<TranscriptEpochTable>(&key)
            .unwrap()
            .unwrap()
            .start
    };
    let inherited = epoch();
    let copied = world().core.sessions.transcript(&owner).unwrap();
    let Some(session_message::Info::Shell(shell)) = copied.last() else {
        panic!("fork must copy the completed shell")
    };
    let boundary = shell.id.as_lossless().to_utf8().unwrap();
    assert_ne!(boundary, format!("msg_{parent}_complete"));
    assert_empty_skills_after_compaction(&target, &child, &read, &boundary).await;
    assert!(epoch() > inherited);
    target.close().await;
}

#[compio::test]
async fn session_skills_accepts_empty_instructions_after_move_and_manual_compaction() {
    use ycoding_core::ycoding_store::{KeyPart, session::InstructionStateTable, tuple_key};

    let source = fixture("http://127.0.0.1:1").await;
    let read = world().store.read_statement(usize::MAX);
    let target = fixture_with_runner_store("http://127.0.0.1:1", read.client().clone()).await;
    let id = &source.root;
    let owner = sid(id);
    let sessions = &world().core.sessions;
    let key = tuple_key(&[KeyPart::String(owner.as_lossless())]);
    let state = || {
        world()
            .store
            .snapshot()
            .unwrap()
            .get::<InstructionStateTable>(&key)
            .unwrap()
    };
    let sources = [ycoding_core::instructions::constant(
        "core/move",
        "Before move",
    )];
    select_large_model(id).await;
    sessions
        .prepare_instructions(&owner, &sources, 1)
        .await
        .unwrap();
    assert!(state().is_some());
    remote_derived_support::message(
        id,
        "asked",
        "user",
        10,
        &format!(
            r#"{{"text":"{}","time":{{"created":10,"consumed":10}}}}"#,
            "context ".repeat(1000)
        ),
    )
    .await;
    remote_derived_support::message(id, "complete", "assistant", 11, ANSWER).await;
    let (server, mut client) = open(&source).await;
    let _: v5::SessionMoveResult = ask(
        &mut client,
        "session.move",
        scope(id),
        v5::SessionMoveRequest {
            params: v5::SessionMoveRequestParams {
                session_id: text(id),
            },
            payload: v5::LocationRef {
                directory: text(&target.directory),
                workspace_id: None,
            },
        },
    )
    .await;
    assert!(state().is_none());
    drop(client);
    server.shutdown().await.unwrap();

    assert_empty_skills_after_compaction(&target, id, &read, &format!("msg_{id}_complete")).await;
    source.close().await;
    target.close().await;
}

async fn assert_empty_skills_after_compaction(
    target: &Fixture,
    id: &str,
    read: &ycoding_core::ycoding_store::ReadStatement,
    boundary: &str,
) {
    use ycoding_core::ycoding_store::{KeyPart, session::InstructionStateTable, tuple_key};

    let owner = sid(id);
    let sessions = &world().core.sessions;
    let key = tuple_key(&[KeyPart::String(owner.as_lossless())]);
    let state = || {
        world()
            .store
            .snapshot()
            .unwrap()
            .get::<InstructionStateTable>(&key)
            .unwrap()
    };
    assert!(state().is_none());
    let (server, mut client) = open(target).await;
    let compact: v5::SessionCompactResult = ask(
        &mut client,
        "session.compact",
        scope(id),
        v5::SessionCompactRequest {
            params: v5::SessionCompactRequestParams {
                session_id: text(id),
            },
            payload: v5::SessionCompactRequestPayload {
                id: None,
                return_on_admission: None,
            },
        },
    )
    .await;
    assert_eq!(
        (compact.data.trigger, compact.data.status),
        (4, 1),
        "{:?}",
        compact.data.failure
    );
    assert_eq!(units(&compact.data.requested_through.message_id), boundary);
    assert!(state().is_none());
    let request = || v5::SessionSkillsRequest {
        params: v5::SessionSkillsRequestParams {
            session_id: text(id),
        },
    };
    let before = sessions.log(&owner, None, 64).unwrap().events;
    assert!(
        !before
            .iter()
            .any(|entry| entry.event.0.event_type.as_str() == Some("session.step.started"))
    );
    for _ in 0..2 {
        let rows = read.usage().rows;
        let skills: v5::SessionSkillsResult =
            ask(&mut client, "session.skills", scope(id), request()).await;
        assert!(skills.data.items.is_empty());
        let read = read.usage().rows - rows;
        assert!(read <= 8, "{read} rows");
        assert!(state().is_none());
    }
    assert_eq!(
        sessions.log(&owner, None, 64).unwrap().events.len(),
        before.len()
    );
    sessions
        .prepare_instructions(
            &owner,
            &[ycoding_core::instructions::constant(
                "core/new",
                "After compaction",
            )],
            15,
        )
        .await
        .unwrap();
    let primary = key.clone();
    assert!(
        world()
            .store
            .submit(move |tx| tx.delete::<InstructionStateTable>(&primary))
            .unwrap()
            .await
            .unwrap()
    );
    let missing: v5::InvalidRequestError =
        refuse(&mut client, "session.skills", scope(id), request()).await;
    assert_eq!(units(missing.kind.as_ref().unwrap()), "unavailable");
    drop(client);
    server.shutdown().await.unwrap();
}

#[compio::test]
async fn session_skills_reads_prepared_instruction_keys_and_refuses_unavailable_lineage() {
    use ycoding_core::ycoding_store::{
        KeyPart,
        session::{InstructionStateTable, NewEvent},
        tuple_key,
    };

    let read = world().store.read_statement(usize::MAX);
    let fixture = fixture_with_runner_store("http://127.0.0.1:1", read.client().clone()).await;
    let sessions = &world().core.sessions;
    let mut owner = sid(&fixture.root);
    let update = |id: &session::Id, index: i64, value: &str| NewEvent {
        id: format!("evt_instruction_{}_{index}", fixture.root).into(),
        aggregate_id: id.as_lossless().clone(),
        created: index + 1,
        type_: "session.instructions.updated.2".into(),
        data: ObjectEncoder::new()
            .field("sessionID", id)
            .field(
                "delta",
                &ObjectEncoder::new()
                    .field("core/decision-input", value)
                    .finish(),
            )
            .finish(),
    };
    for index in 0..130 {
        sessions
            .publish(update(&owner, index, &format!("{index:064x}")))
            .await
            .unwrap();
    }
    for _ in 0..16 {
        owner = sessions.fork(&owner, None).await.unwrap().id;
    }
    let id = owner.as_lossless().to_utf8().unwrap();
    let primary = tuple_key(&[KeyPart::String(owner.as_lossless())]);
    let inherited = world()
        .store
        .snapshot()
        .unwrap()
        .get::<InstructionStateTable>(&primary)
        .unwrap()
        .unwrap();
    sessions
        .publish(NewEvent {
            id: format!("evt_skill_{}", fixture.root).into(),
            aggregate_id: owner.as_lossless().clone(),
            created: 131,
            type_: "session.skill.activated.1".into(),
            data: ObjectEncoder::new()
                .field("sessionID", &owner)
                .field("id", "audit")
                .field("name", "Audit")
                .field("text", "Body")
                .field(
                    "conflicts",
                    &parse_json(
                        r#"{"skills":[],"instructions":["core/decision-input","api/guide"]}"#,
                    )
                    .unwrap(),
                )
                .finish(),
        })
        .await
        .unwrap();
    let (server, mut client) = open(&fixture).await;
    let request = || v5::SessionSkillsRequest {
        params: v5::SessionSkillsRequestParams {
            session_id: text(&id),
        },
    };
    let before = read.usage().rows;
    let current: v5::SessionSkillsResult =
        ask(&mut client, "session.skills", scope(&id), request()).await;
    let Some(v5::session_skills_result_data_item::Kind::Value1(item)) = &current.data.items[0].kind
    else {
        panic!("active skill")
    };
    assert_eq!(units(&item.conflicts.items[0].id), "core/decision-input");
    let current_rows = read.usage().rows - before;
    let entry = ycoding_core::ycoding_schema::instruction_entry::Info::decode(
        &parse_json(r#"{"key":"guide","value":"Live"}"#).unwrap(),
    )
    .unwrap();
    sessions
        .put_instruction_entry(&owner, entry.clone(), 131)
        .await
        .unwrap();
    let live: v5::SessionSkillsResult =
        ask(&mut client, "session.skills", scope(&id), request()).await;
    let Some(v5::session_skills_result_data_item::Kind::Value1(item)) = &live.data.items[0].kind
    else {
        panic!("active skill")
    };
    assert_eq!(units(&item.conflicts.items[1].id), "api/guide");
    sessions
        .remove_instruction_entry(&owner, &entry.key, 132)
        .await
        .unwrap();
    let mut earlier = inherited.clone();
    earlier.through_seq = earlier.epoch_start;
    earlier.current_values = earlier.initial_values.clone();
    for (prepared, removed) in [
        (None, false),
        (Some(earlier), false),
        (Some(inherited), true),
    ] {
        if removed {
            sessions
                .publish(update(&owner, 132, "removed"))
                .await
                .unwrap();
        }
        let key = primary.clone();
        let old = prepared.clone();
        world()
            .store
            .submit(move |tx| {
                if let Some(old) = old {
                    InstructionStateTable::put(tx, &old)?;
                } else {
                    tx.delete::<InstructionStateTable>(&key)?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        for _ in 0..2 {
            let before = read.usage().rows;
            let failure: v5::InvalidRequestError =
                refuse(&mut client, "session.skills", scope(&id), request()).await;
            assert_eq!(units(failure.kind.as_ref().unwrap()), "unavailable");
            assert!(units(&failure.message).contains("instruction state"));
            assert!((1..=8).contains(&(read.usage().rows - before)));
            assert_eq!(
                world()
                    .store
                    .snapshot()
                    .unwrap()
                    .get::<InstructionStateTable>(&primary)
                    .unwrap(),
                prepared
            );
        }
        sessions
            .prepare_instructions(&owner, &[], 134)
            .await
            .unwrap();
        let recovered: v5::SessionSkillsResult =
            ask(&mut client, "session.skills", scope(&id), request()).await;
        let Some(v5::session_skills_result_data_item::Kind::Value1(item)) =
            &recovered.data.items[0].kind
        else {
            panic!("active skill")
        };
        assert_eq!(item.conflicts.items.len(), usize::from(!removed));
    }
    assert!(
        (2..=8).contains(&current_rows),
        "session.skills read {current_rows} rows on a prepared fork"
    );
    drop(client);
    server.shutdown().await.unwrap();
    fixture.close().await;
}

#[compio::test]
async fn command_shell_skills_conflict_and_agent_switch_are_typed_and_durable_over_socket() {
    let fixture = fixture("http://127.0.0.1:1").await;
    let (server, mut client) = open(&fixture).await;
    let id = fixture.root.clone();
    let command = |name: &str, arguments: &str| v5::SessionCommandRequest {
        params: v5::SessionCommandRequestParams {
            session_id: text(&id),
        },
        payload: v5::SessionCommandRequestPayload {
            id: Some(text("msg_ingress_command")),
            command: text(name),
            arguments: Some(text(arguments)),
            agent: None,
            model: None,
            files: None,
            agents: None,
            delivery: Some(2),
            resume: Some(false),
        },
    };
    let admitted: v5::SessionCommandResult = ask(
        &mut client,
        "session.command",
        scope(&id),
        command("review", "first second"),
    )
    .await;
    assert_eq!(units(&admitted.data.id), "msg_ingress_command");
    assert_eq!(
        admitted.data.r#type,
        v5::SessionAdmissionReceiptType::User as i32
    );
    assert_eq!(
        admitted.data.delivery,
        v5::SessionAdmissionReceiptDelivery::Queue as i32
    );
    let retried: v5::SessionCommandResult = ask(
        &mut client,
        "session.command",
        scope(&id),
        command("missing", "ignored"),
    )
    .await;
    assert_eq!(admitted, retried);
    assert_eq!(
        units(
            &pending_user(&mut client, &id, "msg_ingress_command")
                .await
                .data
                .text
        ),
        "Review first second"
    );
    let pending = world().core.sessions.pending_list(&sid(&id)).unwrap();
    assert_eq!(pending.len(), 1);
    let _: v5::SessionShellResult = ask(
        &mut client,
        "session.shell",
        scope(&id),
        v5::SessionShellRequest {
            params: v5::SessionShellRequestParams {
                session_id: text(&id),
            },
            payload: v5::SessionShellRequestPayload {
                id: Some(text("msg_ingress_shell")),
                command: text("printf ingress-shell"),
            },
        },
    )
    .await;
    let transcript = world().core.sessions.transcript(&sid(&id)).unwrap();
    let shell = transcript
        .iter()
        .find(|message| {
            matches!(
                message,
                ycoding_core::ycoding_schema::session_message::Info::Shell(_)
            )
        })
        .unwrap();
    let json = ycoding_core::ycoding_schema::DomainEncode::encode(shell);
    assert!(ycoding_core::ycoding_schema::stringify_json(&json).contains("ingress-shell"));
    let ycoding_core::ycoding_schema::session_message::Info::Shell(shell) = shell else {
        panic!("expected Shell transcript")
    };
    assert_eq!(
        fixture
            .platform
            .shell
            .get(&shell.shell_id)
            .await
            .unwrap()
            .command,
        "printf ingress-shell".into()
    );
    for name in ["audit", "review", "audit"] {
        let _: v5::SessionSkillResult = ask(
            &mut client,
            "session.skill",
            scope(&id),
            v5::SessionSkillRequest {
                params: v5::SessionSkillRequestParams {
                    session_id: text(&id),
                },
                payload: v5::SessionSkillRequestPayload {
                    id: None,
                    skill: text(name),
                    resume: Some(false),
                },
            },
        )
        .await;
    }
    let statuses: v5::SessionSkillsResult = ask(
        &mut client,
        "session.skills",
        scope(&id),
        v5::SessionSkillsRequest {
            params: v5::SessionSkillsRequestParams {
                session_id: text(&id),
            },
        },
    )
    .await;
    assert_eq!(statuses.data.items.len(), 2);
    let _: v5::SessionResolveSkillConflictResult = ask(
        &mut client,
        "session.resolveSkillConflict",
        scope(&id),
        v5::SessionResolveSkillConflictRequest {
            params: v5::SessionResolveSkillConflictRequestParams {
                session_id: text(&id),
            },
            payload: v5::SessionResolveSkillConflictRequestPayload {
                winner: text("audit"),
                loser: text("review"),
            },
        },
    )
    .await;
    assert_eq!(
        world().core.sessions.skills(&sid(&id), &[]).unwrap()[1].state,
        session_skill_status::State::Inactive {
            inactive_reason: "conflict_resolved".into()
        }
    );
    let _: v5::SkillConflictNotFoundError = refuse(
        &mut client,
        "session.resolveSkillConflict",
        scope(&id),
        v5::SessionResolveSkillConflictRequest {
            params: v5::SessionResolveSkillConflictRequestParams {
                session_id: text(&id),
            },
            payload: v5::SessionResolveSkillConflictRequestPayload {
                winner: text("audit"),
                loser: text("review"),
            },
        },
    )
    .await;
    let _: v5::SessionSwitchAgentResult = ask(
        &mut client,
        "session.switchAgent",
        scope(&id),
        v5::SessionSwitchAgentRequest {
            params: v5::SessionSwitchAgentRequestParams {
                session_id: text(&id),
            },
            payload: v5::SessionSwitchAgentRequestPayload {
                agent: text("reviewer"),
            },
        },
    )
    .await;
    assert_eq!(
        world().core.sessions.get(&sid(&id)).unwrap().unwrap().agent,
        Some("reviewer".into())
    );
    assert_eq!(
        world().core.sessions.skills(&sid(&id), &[]).unwrap()[0].state,
        session_skill_status::State::Inactive {
            inactive_reason: "agent_switched".into()
        }
    );
    world().core.execution.interrupt(&sid(&id)).await.unwrap();
    drop(client);
    server.shutdown().await.unwrap();
    fixture.close().await;
}

#[compio::test]
async fn command_admits_on_prior_model_when_switch_is_blocked_without_a_notice() {
    let fixture = fixture("http://127.0.0.1:1").await;
    let id = fixture.root.clone();
    let (server, mut client) = open(&fixture).await;
    let _: v5::SessionSwitchModelResult = ask(
        &mut client,
        "session.switchModel",
        scope(&id),
        v5::SessionSwitchModelRequest {
            params: v5::SessionSwitchModelRequestParams {
                session_id: text(&id),
            },
            payload: v5::SessionSwitchModelRequestPayload {
                model: Some(v5::ModelRef {
                    provider_id: text("fixture"),
                    id: text("large"),
                    variant: None,
                    profile: None,
                }),
            },
        },
    )
    .await;
    remote_derived_support::message(
        &id,
        "oversized",
        "user",
        2,
        &format!(
            r#"{{"text":"{}","time":{{"created":2,"consumed":2}}}}"#,
            "context ".repeat(1000)
        ),
    )
    .await;
    remote_derived_support::message(&id, "answer", "assistant", 3, ANSWER).await;
    let before = world()
        .core
        .sessions
        .log(&sid(&id), None, 512)
        .unwrap()
        .events
        .len();
    let command = || v5::SessionCommandRequest {
        params: v5::SessionCommandRequestParams {
            session_id: text(&id),
        },
        payload: v5::SessionCommandRequestPayload {
            id: Some(text("msg_blocked_command")),
            command: text("review"),
            arguments: Some(text("changes")),
            model: Some(v5::ModelRef {
                provider_id: text("fixture"),
                id: text("small"),
                variant: None,
                profile: None,
            }),
            agent: None,
            agents: None,
            files: None,
            delivery: None,
            resume: Some(false),
        },
    };
    let admitted: v5::SessionCommandResult =
        ask(&mut client, "session.command", scope(&id), command()).await;
    let retried: v5::SessionCommandResult =
        ask(&mut client, "session.command", scope(&id), command()).await;
    assert_eq!(admitted, retried);
    let pending = world().core.sessions.pending_list(&sid(&id)).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        pending[0].data,
        parse_json(r#"{"text":"Review changes","metadata":{"inputOrigin":"direct"}}"#).unwrap()
    );
    assert_eq!(
        world()
            .core
            .sessions
            .get(&sid(&id))
            .unwrap()
            .unwrap()
            .model
            .unwrap()
            .id,
        "large".into()
    );
    let after = world()
        .core
        .sessions
        .log(&sid(&id), None, 512)
        .unwrap()
        .events;
    assert_eq!(
        after[before..]
            .iter()
            .map(|entry| entry.event.0.event_type.as_str().unwrap())
            .collect::<Vec<_>>(),
        vec![
            "session.compaction.admitted",
            "session.compaction.started",
            "session.compaction.ended",
            "session.input.admitted"
        ]
    );
    drop(client);
    server.shutdown().await.unwrap();
    fixture.close().await;
}

#[compio::test]
async fn switching_models_keeps_live_subscriptions_and_the_local_connection() {
    let fixture = fixture("http://127.0.0.1:1").await;
    let id = fixture.root.clone();
    let (server, mut client) = open(&fixture).await;
    let global = v5::Scope {
        target: Some(v5::scope::Target::Global(v5::Empty {})),
    };
    let request = client
        .send(
            "event.subscribe",
            global.clone(),
            v5::EventSubscribeRequest {
                scope: global.clone(),
            }
            .encode_to_vec(),
        )
        .await;
    client.subscribe_events(&request, global).await;
    let request = client
        .send(
            "session.log",
            scope(&id),
            v5::SessionLogRequest {
                params: v5::SessionLogRequestParams {
                    session_id: text(&id),
                },
                query: v5::SessionLogRequestQuery {
                    after: None,
                    follow: Some(true),
                },
            }
            .encode_to_vec(),
        )
        .await;
    client.subscribe_log(&request, scope(&id)).await;
    let epoch = client.epoch.clone();
    for name in ["large", "code"] {
        let _: v5::SessionSwitchModelResult = ask(
            &mut client,
            "session.switchModel",
            scope(&id),
            v5::SessionSwitchModelRequest {
                params: v5::SessionSwitchModelRequestParams {
                    session_id: text(&id),
                },
                payload: v5::SessionSwitchModelRequestPayload {
                    model: Some(v5::ModelRef {
                        provider_id: text("fixture"),
                        id: text(name),
                        variant: None,
                        profile: None,
                    }),
                },
            },
        )
        .await;
        let _: v5::SessionGetResult = ask(
            &mut client,
            "session.get",
            scope(&id),
            v5::SessionGetRequest {
                params: v5::SessionGetRequestParams {
                    session_id: text(&id),
                },
            },
        )
        .await;
        ycoding_core::exec::timeout(support::WAIT, async {
            loop {
                let observed = |kind: &str| {
                    client
                        .batches
                        .iter()
                        .flat_map(|batch| &batch.events)
                        .any(|event| {
                            if event.event.type_name != kind {
                                return false;
                            }
                            let selected = if kind == v5::PublicEvent::full_name() {
                                match v5::PublicEvent::decode(event.event.payload.as_slice())
                                    .unwrap()
                                    .kind
                                {
                                    Some(v5::public_event::Kind::SessionModelSelected(
                                        selected,
                                    )) => selected,
                                    _ => return false,
                                }
                            } else {
                                match v5::SessionLogItem::decode(event.event.payload.as_slice())
                                    .unwrap()
                                    .kind
                                {
                                    Some(v5::session_log_item::Kind::Value3(selected)) => selected,
                                    _ => return false,
                                }
                            };
                            units(&selected.data.session_id) == id
                                && selected
                                    .data
                                    .model
                                    .as_ref()
                                    .is_some_and(|model| units(&model.id) == name)
                        })
                };
                if observed(&v5::PublicEvent::full_name())
                    && observed(&v5::SessionLogItem::full_name())
                {
                    break;
                }
                assert!(
                    client.close.is_none(),
                    "model selection closed the socket: {:?}",
                    client.close
                );
                client.step().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(client.epoch, epoch);
        assert!(client.close.is_none());
    }
    drop(client);
    server.shutdown().await.unwrap();
    fixture.close().await;
}

#[compio::test]
async fn switching_without_a_model_returns_the_session_to_auto_durably() {
    let fixture = fixture("http://127.0.0.1:1").await;
    let id = fixture.root.clone();
    let (server, mut client) = open(&fixture).await;
    for model in [
        Some(v5::ModelRef {
            provider_id: text("fixture"),
            id: text("code"),
            variant: None,
            profile: None,
        }),
        None,
        None,
    ] {
        let expected = model.is_some();
        let _: v5::SessionSwitchModelResult = ask(
            &mut client,
            "session.switchModel",
            scope(&id),
            v5::SessionSwitchModelRequest {
                params: v5::SessionSwitchModelRequestParams {
                    session_id: text(&id),
                },
                payload: v5::SessionSwitchModelRequestPayload { model },
            },
        )
        .await;
        let stored = world().core.sessions.get(&sid(&id)).unwrap().unwrap();
        assert_eq!(stored.model.is_some(), expected);
    }
    let selections = world()
        .core
        .sessions
        .log(&sid(&id), None, 512)
        .unwrap()
        .events
        .into_iter()
        .filter(|entry| entry.event.0.event_type.as_str() == Some("session.model.selected"))
        .map(|entry| entry.event.0.data.encode())
        .collect::<Vec<_>>();
    for data in &selections {
        let JsonValue::Object(data) = data else {
            panic!("model selection data is not an object")
        };
        assert!(data.get(&"sessionID".into()).is_some());
        ycoding_core::ycoding_schema::model::Ref::decode(
            data.get(&"model".into())
                .expect("0.4.2 requires a model on every selection"),
        )
        .unwrap();
    }
    let Some(JsonValue::Object(automatic)) = selections.last() else {
        panic!("model selection data is not an object")
    };
    assert!(automatic.get(&"automatic".into()).is_some());
    server.shutdown().await.unwrap();

    let (restarted, mut reconnected) = open(&fixture).await;
    let session: v5::SessionGetResult = ask(
        &mut reconnected,
        "session.get",
        scope(&id),
        v5::SessionGetRequest {
            params: v5::SessionGetRequestParams {
                session_id: text(&id),
            },
        },
    )
    .await;
    assert!(session.data.model.is_none());
    restarted.shutdown().await.unwrap();
}

#[compio::test]
async fn switch_and_command_failures_preserve_categories_messages_and_prior_selection() {
    let fixture = fixture("http://127.0.0.1:1").await;
    let id = fixture.root.clone();
    let (server, mut client) = open(&fixture).await;
    let _: v5::SessionSwitchModelResult = ask(
        &mut client,
        "session.switchModel",
        scope(&id),
        v5::SessionSwitchModelRequest {
            params: v5::SessionSwitchModelRequestParams {
                session_id: text(&id),
            },
            payload: v5::SessionSwitchModelRequestPayload {
                model: Some(v5::ModelRef {
                    provider_id: text("fixture"),
                    id: text("code"),
                    variant: None,
                    profile: None,
                }),
            },
        },
    )
    .await;
    let before = world()
        .core
        .sessions
        .log(&sid(&id), None, 512)
        .unwrap()
        .events;
    for (name, variant, switch_message, command_message) in [
        (
            "missing",
            None,
            "Target model is unavailable. Refresh the model catalog and select an available model.",
            "Model unavailable: fixture/missing",
        ),
        (
            "code",
            Some("missing"),
            "Target model variant is unavailable. Select a supported variant.",
            "Variant unavailable for fixture/code: missing",
        ),
        (
            "unsupported",
            None,
            "Target model uses an unsupported provider package. Check provider configuration.",
            "Unsupported package for fixture/unsupported: @fixture/unsupported",
        ),
    ] {
        let model = v5::ModelRef {
            provider_id: text("fixture"),
            id: text(name),
            variant: variant.map(text),
            profile: None,
        };
        let failed: v5::UnknownError = refuse(
            &mut client,
            "session.switchModel",
            scope(&id),
            v5::SessionSwitchModelRequest {
                params: v5::SessionSwitchModelRequestParams {
                    session_id: text(&id),
                },
                payload: v5::SessionSwitchModelRequestPayload {
                    model: Some(model.clone()),
                },
            },
        )
        .await;
        assert_eq!(units(&failed.message), switch_message);
        assert!(units(failed.r#ref.as_ref().unwrap()).starts_with("err_"));
        let failed: v5::CommandEvaluationError = refuse(
            &mut client,
            "session.command",
            scope(&id),
            v5::SessionCommandRequest {
                params: v5::SessionCommandRequestParams {
                    session_id: text(&id),
                },
                payload: v5::SessionCommandRequestPayload {
                    id: Some(text("msg_invalid_command")),
                    command: text("review"),
                    arguments: Some(text("changes")),
                    model: Some(model),
                    agent: None,
                    agents: None,
                    files: None,
                    delivery: None,
                    resume: Some(false),
                },
            },
        )
        .await;
        assert_eq!(units(&failed.message), command_message);
        assert_eq!(
            world()
                .core
                .sessions
                .get(&sid(&id))
                .unwrap()
                .unwrap()
                .model
                .unwrap()
                .id,
            "code".into()
        );
        assert!(
            world()
                .core
                .sessions
                .pending_list(&sid(&id))
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            world()
                .core
                .sessions
                .log(&sid(&id), None, 512)
                .unwrap()
                .events,
            before
        );
    }
    drop(client);
    server.shutdown().await.unwrap();
    fixture.close().await;
}

#[compio::test]
async fn compact_switch_move_and_subagent_launch_use_backend_owners_over_socket() {
    let fixture = fixture("http://127.0.0.1:1").await;
    let (server, mut client) = open(&fixture).await;
    let id = fixture.root.clone();
    let model = |name| v5::ModelRef {
        provider_id: text("fixture"),
        id: text(name),
        variant: None,
        profile: None,
    };
    let _: v5::SessionSwitchModelResult = ask(
        &mut client,
        "session.switchModel",
        scope(&id),
        v5::SessionSwitchModelRequest {
            params: v5::SessionSwitchModelRequestParams {
                session_id: text(&id),
            },
            payload: v5::SessionSwitchModelRequestPayload {
                model: Some(model("code")),
            },
        },
    )
    .await;
    assert_eq!(
        world()
            .core
            .sessions
            .get(&sid(&id))
            .unwrap()
            .unwrap()
            .model
            .unwrap()
            .id,
        "code".into()
    );
    let refused: v5::UnknownError = refuse(
        &mut client,
        "session.switchModel",
        scope(&id),
        v5::SessionSwitchModelRequest {
            params: v5::SessionSwitchModelRequestParams {
                session_id: text(&id),
            },
            payload: v5::SessionSwitchModelRequestPayload {
                model: Some(model("tiny")),
            },
        },
    )
    .await;
    assert_eq!(
        units(&refused.message),
        "Context compaction could not complete the model switch. The prior model remains selected; inspect compaction status before retrying."
    );
    assert!(units(refused.r#ref.as_ref().unwrap()).starts_with("err_"));
    let _: v5::UnknownError = refuse(
        &mut client,
        "session.switchModel",
        scope(&id),
        v5::SessionSwitchModelRequest {
            params: v5::SessionSwitchModelRequestParams {
                session_id: text(&id),
            },
            payload: v5::SessionSwitchModelRequestPayload {
                model: Some(model("missing")),
            },
        },
    )
    .await;
    assert_eq!(
        world()
            .core
            .sessions
            .get(&sid(&id))
            .unwrap()
            .unwrap()
            .model
            .unwrap()
            .id,
        "code".into()
    );
    remote_derived_support::message(
        &id,
        "user",
        "user",
        10,
        r#"{"text":"question","time":{"created":10,"consumed":10}}"#,
    )
    .await;
    let compacted: v5::SessionCompactResult = ask(
        &mut client,
        "session.compact",
        scope(&id),
        v5::SessionCompactRequest {
            params: v5::SessionCompactRequestParams {
                session_id: text(&id),
            },
            payload: v5::SessionCompactRequestPayload {
                id: Some(text("cmp_ingress_manual")),
                return_on_admission: None,
            },
        },
    )
    .await;
    assert_eq!(compacted.data.trigger, 4);
    assert!([1, 2].contains(&compacted.data.status));
    assert!(
        world()
            .core
            .sessions
            .compaction_job(
                &ycoding_core::session::compaction_execution::job_id(&"cmp_ingress_manual".into())
                    .unwrap()
            )
            .unwrap()
            .is_some()
    );
    let launched: v5::SessionSubagentLaunchResult = ask(
        &mut client,
        "session.subagent.launch",
        scope(&id),
        v5::SessionSubagentLaunchRequest {
            params: v5::SessionSubagentLaunchRequestParams {
                parent_id: text(&id),
            },
            payload: v5::SessionSubagentLaunch {
                parent_assistant_message_id: text("msg_ingress_parent"),
                tool_call_id: text("ingress-launch"),
                agent: text("reviewer"),
                description: text("Review"),
                prompt: text("Review the change"),
                model: None,
                background: Some(false),
            },
        },
    )
    .await;
    assert_eq!(units(&launched.data.parent_id), id);
    let child = session::Id::new(units(&launched.data.session_id)).unwrap();
    assert_eq!(
        world()
            .core
            .sessions
            .get(&child)
            .unwrap()
            .unwrap()
            .parent_id,
        Some(sid(&id))
    );
    world().core.execution.interrupt(&child).await.unwrap();
    let _: v5::SessionMoveResult = ask(
        &mut client,
        "session.move",
        scope(&id),
        v5::SessionMoveRequest {
            params: v5::SessionMoveRequestParams {
                session_id: text(&id),
            },
            payload: v5::LocationRef {
                directory: text("child"),
                workspace_id: None,
            },
        },
    )
    .await;
    assert_eq!(
        world()
            .core
            .sessions
            .get(&sid(&id))
            .unwrap()
            .unwrap()
            .location
            .directory
            .as_lossless()
            .as_str(),
        Some(fixture.child_directory.as_str())
    );
    assert!(
        !world()
            .core
            .sessions
            .transcript(&sid(&id))
            .unwrap()
            .is_empty()
    );
    drop(client);
    server.shutdown().await.unwrap();
    fixture.close().await;
}

#[compio::test]
async fn generate_returns_typed_text_without_admitting_or_mutating_transcript() {
    use compio::{
        BufResult,
        io::{AsyncRead, AsyncWriteExt},
        net::TcpListener,
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let provider = ycoding_core::exec::spawn_local(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut bytes = Vec::new();
        let mut buffer = Vec::with_capacity(4096);
        loop {
            buffer.clear();
            let BufResult(count, next) = stream.read(buffer).await;
            buffer = next;
            let count = count.unwrap();
            assert!(count > 0);
            bytes.extend_from_slice(&buffer[..count]);
            if let Some(start) = bytes.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                let header = String::from_utf8_lossy(&bytes[..start]);
                let length = header
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|length| length.trim().parse::<usize>().unwrap())
                    })
                    .unwrap();
                if bytes.len() >= start + 4 + length {
                    break;
                }
            }
        }
        let response = "data: {\"id\":\"generated\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Generated text\"},\"finish_reason\":null}]}\n\ndata: {\"id\":\"generated\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\ndata: [DONE]\n\n";
        stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len())).await.0.unwrap();
        String::from_utf8_lossy(&bytes).into_owned()
    });
    let fixture = fixture(&endpoint).await;
    let (server, mut client) = open(&fixture).await;
    let id = fixture.root.clone();
    select_large_model(&id).await;
    let before = world().core.sessions.transcript(&sid(&id)).unwrap();
    let result: v5::SessionGenerateResult = ask(
        &mut client,
        "session.generate",
        scope(&id),
        v5::SessionGenerateRequest {
            params: v5::SessionGenerateRequestParams {
                session_id: text(&id),
            },
            payload: v5::SessionGenerateRequestPayload {
                prompt: text("Generate a note"),
            },
        },
    )
    .await;
    assert_eq!(units(&result.data.data.text), "Generated text");
    let request = provider.await.unwrap();
    assert!(request.contains("Generate a note"));
    assert_eq!(world().core.sessions.transcript(&sid(&id)).unwrap(), before);
    assert!(
        world()
            .core
            .sessions
            .pending_list(&sid(&id))
            .unwrap()
            .is_empty()
    );
    drop(client);
    server.shutdown().await.unwrap();
    fixture.close().await;
}

#[cfg(target_os = "macos")]
#[compio::test]
async fn session_shell_follows_family_execution_mode_and_switches_via_autonomy_set() {
    let fixture = fixture("http://127.0.0.1:1").await;
    let id = fixture.root.clone();
    let outside = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join(format!(
        ".ycoding-ingress-outside-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&outside).unwrap();
    let blocked = outside.join("blocked.txt");
    let allowed = outside.join("allowed.txt");
    let shell = |command: &str| v5::SessionShellRequest {
        params: v5::SessionShellRequestParams {
            session_id: text(&id),
        },
        payload: v5::SessionShellRequestPayload {
            id: None,
            command: text(command),
        },
    };
    let (server, mut client) = open(&fixture).await;

    let initial: v5::SessionAutonomyGetResult = ask(
        &mut client,
        "session.autonomy.get",
        scope(&id),
        v5::SessionAutonomyGetRequest {
            params: v5::SessionAutonomyGetRequestParams {
                session_id: text(&id),
            },
        },
    )
    .await;
    assert_eq!(initial.data.execution, None);
    assert_eq!(
        initial.data.effective.execution,
        v5::SessionAutonomyExecutionMode::SessionautonomyExecutionmodeSandboxed as i32
    );

    let _: v5::SessionShellResult = ask(
        &mut client,
        "session.shell",
        scope(&id),
        shell(&format!("printf nope > '{}'", blocked.display())),
    )
    .await;
    let first_id = world()
        .core
        .sessions
        .transcript(&sid(&id))
        .unwrap()
        .into_iter()
        .rev()
        .find_map(|message| match message {
            ycoding_core::ycoding_schema::session_message::Info::Shell(shell) => {
                Some(shell.shell_id)
            }
            _ => None,
        })
        .unwrap();
    let first_done = fixture.platform.shell.wait(&first_id).await.unwrap();
    assert_ne!(first_done.exit.map(|code| code.get()), Some(0.0));
    assert!(!blocked.exists());

    let switched: v5::SessionAutonomySetResult = ask(
        &mut client,
        "session.autonomy.set",
        scope(&id),
        v5::SessionAutonomySetRequest {
            params: v5::SessionAutonomySetRequestParams {
                session_id: text(&id),
            },
            payload: v5::SessionAutonomySet {
                kind: Some(v5::session_autonomy_set::Kind::Value9(
                    v5::SessionAutonomySetValue9 {
                        execution:
                            v5::SessionAutonomyExecutionMode::SessionautonomyExecutionmodeFullAccess
                                as i32,
                    },
                )),
            },
        },
    )
    .await;
    assert_eq!(
        switched.data.effective.execution,
        v5::SessionAutonomyExecutionMode::SessionautonomyExecutionmodeFullAccess as i32
    );

    let _: v5::SessionShellResult = ask(
        &mut client,
        "session.shell",
        scope(&id),
        shell(&format!("printf ok > '{}'", allowed.display())),
    )
    .await;
    let second_id = world()
        .core
        .sessions
        .transcript(&sid(&id))
        .unwrap()
        .into_iter()
        .rev()
        .find_map(|message| match message {
            ycoding_core::ycoding_schema::session_message::Info::Shell(shell) => {
                Some(shell.shell_id)
            }
            _ => None,
        })
        .unwrap();
    let second_done = fixture.platform.shell.wait(&second_id).await.unwrap();
    assert_eq!(second_done.exit.map(|code| code.get()), Some(0.0));
    assert_eq!(std::fs::read_to_string(&allowed).unwrap(), "ok");

    drop(client);
    server.shutdown().await.unwrap();
    fixture.close().await;
    let _ = std::fs::remove_dir_all(&outside);
}

#[compio::test]
async fn command_attachments_materialize_once_into_managed_files() {
    let fixture = fixture("http://127.0.0.1:1").await;
    std::fs::write(
        std::path::Path::new(&fixture.directory).join("brief.txt"),
        "brief",
    )
    .unwrap();
    let (server, mut client) = open(&fixture).await;
    let id = fixture.root.clone();
    let command = |uris: &[String]| v5::SessionCommandRequest {
        params: v5::SessionCommandRequestParams {
            session_id: text(&id),
        },
        payload: v5::SessionCommandRequestPayload {
            id: Some(text("msg_command_attachments")),
            command: text("review"),
            arguments: Some(text("files")),
            agent: None,
            model: None,
            files: Some(v5::SessionCommandRequestPayloadFiles {
                items: uris
                    .iter()
                    .map(|uri| v5::PromptInputFileAttachment {
                        uri: text(uri),
                        name: Some(text("attached")),
                        description: None,
                        mention: None,
                    })
                    .collect(),
            }),
            agents: None,
            delivery: Some(2),
            resume: Some(false),
        },
    };
    let brief =
        url::Url::from_file_path(std::path::Path::new(&fixture.directory).join("brief.txt"))
            .unwrap()
            .to_string();
    let admitted: v5::SessionCommandResult = ask(
        &mut client,
        "session.command",
        scope(&id),
        command(&[brief, "data:,inline command".into()]),
    )
    .await;
    assert_eq!(units(&admitted.data.id), "msg_command_attachments");
    assert_eq!(
        admitted.data.delivery,
        v5::SessionAdmissionReceiptDelivery::Queue as i32
    );
    let projected = pending_user(&mut client, &id, "msg_command_attachments").await;
    assert_eq!(projected.edit_revision, None);
    let files = &projected.data.files.as_ref().unwrap().items;
    let store = attachment_store::Store::new(fixture.path.join("data/ycoding")).unwrap();
    let content = |file: &v5::PromptFileAttachment| {
        store
            .read(
                &ycoding_core::ycoding_schema::prompt::ManagedAttachmentContent {
                    digest: ycoding_core::ycoding_schema::prompt::AttachmentDigest(
                        units(&file.content.digest).as_str().into(),
                    ),
                    bytes: ycoding_core::ycoding_schema::schema::NonNegativeInt::new(
                        file.content.bytes as i64,
                    )
                    .unwrap(),
                    path: units(&file.content.path).as_str().into(),
                },
            )
            .unwrap()
    };
    assert_eq!(
        files
            .iter()
            .map(|file| (
                content(file),
                units(&file.mime),
                file.name.as_ref().map(units)
            ))
            .collect::<Vec<_>>(),
        [
            (
                b"brief".to_vec(),
                "text/plain".into(),
                Some("attached".into())
            ),
            (
                b"inline command".to_vec(),
                "text/plain".into(),
                Some("attached".into())
            ),
        ]
    );
    fn count(path: &std::path::Path) -> usize {
        std::fs::read_dir(path).map_or(0, |entries| {
            entries
                .map(|entry| entry.unwrap().path())
                .map(|path| {
                    if path.is_dir() {
                        count(&path)
                    } else if path.file_name().and_then(|name| name.to_str())
                        == Some(".retirement.lock")
                    {
                        0
                    } else {
                        1
                    }
                })
                .sum()
        })
    }
    let stored = count(&fixture.path.join("data/ycoding/attachments"));
    assert_eq!(stored, 2);
    let retried: v5::SessionCommandResult = ask(
        &mut client,
        "session.command",
        scope(&id),
        command(&["data:,not imported".into()]),
    )
    .await;
    assert_eq!(retried, admitted);
    assert_eq!(
        count(&fixture.path.join("data/ycoding/attachments")),
        stored
    );
    drop(client);
    server.shutdown().await.unwrap();
    fixture.close().await;
}

#[compio::test]
async fn subagent_switch_model_commits_at_the_boundary_and_maps_every_failure() {
    let fixture = fixture("http://127.0.0.1:1").await;
    let id = fixture.root.clone();
    let (server, mut client) = open(&fixture).await;
    let launched: v5::SessionSubagentLaunchResult = ask(
        &mut client,
        "session.subagent.launch",
        scope(&id),
        v5::SessionSubagentLaunchRequest {
            params: v5::SessionSubagentLaunchRequestParams {
                parent_id: text(&id),
            },
            payload: v5::SessionSubagentLaunch {
                parent_assistant_message_id: text("msg_switch_parent"),
                tool_call_id: text("ingress-switch-launch"),
                agent: text("reviewer"),
                description: text("Review"),
                prompt: text("Review the change"),
                model: None,
                background: Some(false),
            },
        },
    )
    .await;
    let child = units(&launched.data.session_id);
    world()
        .core
        .execution
        .interrupt(&sid(&child))
        .await
        .unwrap();
    let current = world()
        .core
        .sessions
        .get(&sid(&child))
        .unwrap()
        .unwrap()
        .model
        .unwrap();
    let expected = v5::ModelRef {
        provider_id: text(current.provider_id.0.as_str().unwrap()),
        id: text(current.id.as_str().unwrap()),
        variant: current
            .variant
            .as_ref()
            .map(|variant| text(variant.as_str().unwrap())),
        profile: current
            .profile
            .as_ref()
            .map(|profile| text(profile.0.as_str().unwrap())),
    };
    let model = |name: &str, profile: Option<&str>| v5::ModelRef {
        provider_id: text("fixture"),
        id: text(name),
        variant: None,
        profile: profile.map(text),
    };
    let request = |child: &str, expected: v5::ModelRef, model: v5::ModelRef| {
        v5::SessionSubagentSwitchModelRequest {
            params: v5::SessionSubagentSwitchModelRequestParams {
                parent_id: text(&id),
                child_id: text(child),
            },
            payload: v5::SessionSubagentModel {
                expected_model: expected,
                model,
            },
        }
    };
    let switched: v5::SessionSubagentSwitchModelResult = ask(
        &mut client,
        "session.subagent.switchModel",
        scope(&id),
        request(&child, expected, model("large", None)),
    )
    .await;
    assert_eq!(units(&switched.data.model.id), "large");
    assert_eq!(units(&switched.data.session_id), child);
    assert_eq!(
        world()
            .core
            .sessions
            .get(&sid(&child))
            .unwrap()
            .unwrap()
            .model
            .unwrap()
            .id
            .as_str(),
        Some("large")
    );
    let large = model("large", None);
    let conflict: v5::ConflictError = refuse(
        &mut client,
        "session.subagent.switchModel",
        scope(&id),
        request(&child, model("code", None), large.clone()),
    )
    .await;
    assert!(units(&conflict.message).contains("changed before selection"));
    let missing: v5::InvalidRequestError = refuse(
        &mut client,
        "session.subagent.switchModel",
        scope(&id),
        request(&child, large.clone(), model("nope", None)),
    )
    .await;
    assert_eq!(units(missing.field.as_ref().unwrap()), "model");
    assert_eq!(
        units(&missing.message),
        "The model, variant, provider or authority is unavailable; the child's selection is unchanged."
    );
    let profile: v5::InvalidRequestError = refuse(
        &mut client,
        "session.subagent.switchModel",
        scope(&id),
        request(&child, large.clone(), model("large", Some("Missing"))),
    )
    .await;
    assert_eq!(units(profile.field.as_ref().unwrap()), "model.profile");
    assert_eq!(
        units(&profile.message),
        "Selected model profile is unavailable. Reconnect or select the profile again."
    );
    let tiny: v5::InvalidRequestError = refuse(
        &mut client,
        "session.subagent.switchModel",
        scope(&id),
        request(&child, large.clone(), model("tiny", None)),
    )
    .await;
    assert_eq!(units(tiny.field.as_ref().unwrap()), "model");
    assert_eq!(
        units(&tiny.message),
        "The selected model cannot be used without changing the child's context or profile."
    );
    let _: v5::ForbiddenError = refuse(
        &mut client,
        "session.subagent.switchModel",
        scope(&id),
        request(&id, large.clone(), model("code", None)),
    )
    .await;
    let unknown: v5::SessionNotFoundError = refuse(
        &mut client,
        "session.subagent.switchModel",
        scope(&id),
        request("ses_nope", large, model("code", None)),
    )
    .await;
    assert_eq!(units(&unknown.session_id), "ses_nope");
    assert_eq!(
        world()
            .core
            .sessions
            .get(&sid(&child))
            .unwrap()
            .unwrap()
            .model
            .unwrap()
            .id
            .as_str(),
        Some("large")
    );
    drop(client);
    server.shutdown().await.unwrap();
    fixture.close().await;
}

#[compio::test]
async fn subagent_switch_model_waits_for_its_active_step_before_replying() {
    use compio::net::TcpListener;
    use futures_channel::oneshot;
    use std::{sync::Mutex, time::Duration};
    use ycoding_core::exec::timeout;
    use ycoding_core::session::run_coordinator::Coordinator;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture = fixture_with_code_context(
        &format!("http://{}", listener.local_addr().unwrap()),
        world().store.clone(),
        32_000,
    )
    .await;
    let (requests, received) = async_channel::unbounded();
    let router = axum::Router::new().route(
        "/chat/completions",
        axum::routing::post(move |body: axum::body::Bytes| {
            let requests = requests.clone();
            async move {
                let (release, held) = oneshot::channel();
                requests.try_send((body, release)).unwrap();
                held.await.unwrap();
                (
                    [("content-type", "text/event-stream")],
                    "data: {\"id\":\"step\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Step complete\"},\"finish_reason\":null}]}\n\ndata: {\"id\":\"step\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                )
            }
        }),
    );
    let (stop_provider, stopped) = oneshot::channel();
    let provider = ycoding_core::exec::spawn_local(async move {
        cyper_axum::serve(listener, router)
            .with_graceful_shutdown(async { stopped.await.unwrap() })
            .await
            .unwrap();
    });

    let entered = Arc::new(Mutex::new(None::<oneshot::Sender<()>>));
    let mut settings = fixture.environment(true).services.clone();
    let core = settings.core.as_mut().unwrap();
    let catalogs = core.catalogs.take().unwrap();
    core.catalogs = Some(Arc::new({
        let entered = entered.clone();
        move |location| {
            let result = catalogs(location);
            if let Some(signal) = entered.lock().unwrap().take() {
                signal.send(()).unwrap();
            }
            result
        }
    }));
    let server = support::start(settings, ycoding_runtime::standard().unwrap()).await;
    let mut client = Client::open(server.address(), &[]).await.unwrap();
    let runner = &fixture.catalogs.session.as_ref().unwrap().runner;
    let coordinator = Coordinator::new(Arc::new(runner.clone()));
    let parent = &fixture.root;
    let model = |name| v5::ModelRef {
        provider_id: text("fixture"),
        id: text(name),
        variant: None,
        profile: None,
    };
    let mut children = Vec::new();
    for (call_id, prompt) in [
        ("held-selected-step", "Run the selected child's Step"),
        ("held-unrelated-step", "Run the unrelated child's Step"),
    ] {
        let launched: v5::SessionSubagentLaunchResult = ask(
            &mut client,
            "session.subagent.launch",
            scope(parent),
            v5::SessionSubagentLaunchRequest {
                params: v5::SessionSubagentLaunchRequestParams {
                    parent_id: text(parent),
                },
                payload: v5::SessionSubagentLaunch {
                    parent_assistant_message_id: text("msg_step_parent"),
                    tool_call_id: text(call_id),
                    agent: text("reviewer"),
                    description: text(prompt),
                    prompt: text(prompt),
                    model: Some(model("code")),
                    background: Some(false),
                },
            },
        )
        .await;
        let child = units(&launched.data.session_id);
        let child_id = sid(&child);
        world().core.execution.interrupt(&child_id).await.unwrap();
        let runs = coordinator.clone();
        let run = ycoding_core::exec::spawn(async move { runs.run(&child_id).await });
        let Ok(Ok((body, release))) = timeout(support::WAIT, received.recv()).await else {
            let ended = timeout(support::WAIT, run).await;
            panic!("{call_id}: no provider request; the child's run ended with {ended:?}");
        };
        let body = std::str::from_utf8(&body).unwrap();
        assert!(body.contains(prompt), "unexpected provider request: {body}");
        assert!(
            body.contains(r#""model":"code""#),
            "unexpected provider request: {body}"
        );
        children.push((child, run, release));
    }
    let [
        (child, run_child, release_child),
        (other, run_other, release_other),
    ]: [_; 2] = children.try_into().ok().unwrap();
    let tasks = async |client: &mut Client| {
        let result: v5::SessionSubagentListResult = ask(
            client,
            "session.subagent.list",
            scope(parent),
            v5::SessionSubagentListRequest {
                params: v5::SessionSubagentListRequestParams {
                    parent_id: text(parent),
                },
                query: v5::SessionSubagentListQuery::default(),
            },
        )
        .await;
        result.data.data.items
    };
    let before = tasks(&mut client).await;
    let (signal, handler_entered) = oneshot::channel();
    *entered.lock().unwrap() = Some(signal);
    let request = client
        .send(
            "session.subagent.switchModel",
            scope(parent),
            v5::SessionSubagentSwitchModelRequest {
                params: v5::SessionSubagentSwitchModelRequestParams {
                    parent_id: text(parent),
                    child_id: text(&child),
                },
                payload: v5::SessionSubagentModel {
                    expected_model: model("code"),
                    model: model("large"),
                },
            }
            .encode_to_vec(),
        )
        .await;
    timeout(support::WAIT, handler_entered)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tasks(&mut client).await, before);
    client.run_for(Duration::from_millis(100)).await;
    assert!(client.close.is_none());
    assert!(
        !client
            .events
            .iter()
            .any(|event| matches!(event, support::Event::Settled(id, _, _) if id == &request)),
        "switch replied while the selected child's provider was still holding the Step"
    );

    release_child.send(()).unwrap();
    let switched: v5::SessionSubagentSwitchModelResult =
        support::success(client.settle(&request).await);
    let after = tasks(&mut client).await;
    let authoritative = after
        .iter()
        .find(|task| units(&task.session_id) == child)
        .unwrap();
    assert_eq!(&switched.data, authoritative);
    assert_eq!(switched.data.model, model("large"));
    assert_eq!(
        after.iter().find(|task| units(&task.session_id) == other),
        before.iter().find(|task| units(&task.session_id) == other)
    );
    assert!(!release_other.is_canceled());
    assert!(!run_other.is_finished());
    release_other.send(()).unwrap();
    for run in [run_child, run_other] {
        timeout(support::WAIT, run).await.unwrap().unwrap().unwrap();
    }
    coordinator.shutdown().await.unwrap();
    drop(client);
    server.shutdown().await.unwrap();
    stop_provider.send(()).unwrap();
    provider.await.unwrap();
    fixture.close().await;
}

#[compio::test]
async fn remote_relocation_uses_an_advertised_destination_without_interrupting_a_busy_session() {
    use ycoding_runtime::Settled;
    let fixture = fixture("http://127.0.0.1:1").await;
    let id = sid(&fixture.root);
    let target_id = format!("{}_destination", fixture.root);
    remote_derived_support::create(
        &target_id,
        &fixture.project,
        &fixture.child_directory,
        None,
        "build",
    )
    .await;
    remote_derived_support::settle_views().await;
    let dispatcher = ycoding_runtime::standard().unwrap();
    let peer = remote_derived_support::peer_until(remote_derived_support::now() + 60_000);
    let invoke = |name: &str, request_id: &str, scope: v5::Scope, payload| {
        dispatcher.invoke_remote(
            fixture.environment(true),
            "workspace-transfer".into(),
            &peer,
            v5::Request {
                request_id: request_id.into(),
                operation_id: support::operation(name).operation_id,
                scope,
                payload,
            },
        )
    };
    let Some(Settled::Result(list)) = invoke(
        "workspace.list",
        "list",
        support::machine(),
        v5::WorkspaceListRequest::default().encode_to_vec(),
    )
    .await
    else {
        panic!("Missing workspaces")
    };
    let Some(v5::result::Outcome::Success(list)) = list.outcome else {
        panic!("Workspace inventory rejected")
    };
    let list = v5::WorkspaceListResult::decode(list.payload.as_slice()).unwrap();
    let destination = list
        .data
        .items
        .into_iter()
        .find(|item| units(&item.directory) == fixture.child_directory)
        .unwrap();
    let relocate = |key| {
        invoke(
            "session.relocate",
            key,
            scope(&fixture.root),
            v5::SessionRelocateRequest {
                params: v5::SessionRelocateRequestParams {
                    session_id: text(&fixture.root),
                },
                payload: v5::SessionRelocateRequestPayload {
                    workspace_id: destination.id.clone(),
                },
            }
            .encode_to_vec(),
        )
    };
    remote_derived_support::activate(&fixture.root).await;
    let Some(Settled::Result(result)) = relocate("busy").await else {
        panic!("Missing busy refusal")
    };
    let Some(v5::result::Outcome::Error(error)) = result.outcome else {
        panic!("Busy Session moved")
    };
    assert_eq!(
        v5::ConnectorError::decode(error.payload.as_slice())
            .unwrap()
            .code,
        7
    );
    assert!(world().core.execution.is_active(&id));
    remote_derived_support::stop(&fixture.root).await;
    let Some(Settled::Result(result)) = relocate("idle").await else {
        panic!("Missing move result")
    };
    assert!(
        matches!(result.outcome, Some(v5::result::Outcome::Success(_))),
        "{:?}",
        result.outcome
    );
    let moved = world().core.sessions.get_async(&id).await.unwrap().unwrap();
    assert_eq!(
        moved.location.directory.as_lossless().as_str(),
        Some(fixture.child_directory.as_str())
    );
    assert!(!world().core.execution.is_active(&id));
    fixture.close().await;
}

#[compio::test]
async fn session_move_refuses_standalone_sessions_and_destinations_in_the_standalone_root() {
    use ycoding_core::ycoding_store::{KeyPart, session::SessionTable, tuple_key};
    let fixture = fixture("http://127.0.0.1:1").await;
    let state = world().core.state.clone();
    let target = std::fs::canonicalize(&state)
        .unwrap()
        .join("standalone-sessions")
        .join(format!("move-{}", fixture.root));
    std::fs::create_dir_all(&target).unwrap();
    let linked = fixture.path.join("linked-standalone");
    std::os::unix::fs::symlink(&target, &linked).unwrap();
    let standalone = LosslessString::from(fixture.other.as_str());
    world()
        .store
        .submit(move |tx| {
            let mut row = tx
                .get::<SessionTable>(&tuple_key(&[KeyPart::String(&standalone)]))?
                .unwrap();
            row.scope = "standalone".into();
            SessionTable::put(tx, &row)
        })
        .unwrap()
        .await
        .unwrap();
    let (server, mut client) = open(&fixture).await;
    for (id, directory, message) in [
        (
            &fixture.root,
            state.join("standalone-sessions").join("moved"),
            "Session scope is unavailable",
        ),
        (
            &fixture.root,
            linked.clone(),
            "Session scope is unavailable",
        ),
        (
            &fixture.other,
            fixture.path.join("child"),
            "Standalone Session operation is unavailable",
        ),
    ] {
        let before = world()
            .core
            .sessions
            .get(&sid(id))
            .unwrap()
            .unwrap()
            .location;
        let error: v5::InvalidRequestError = refuse(
            &mut client,
            "session.move",
            scope(id),
            v5::SessionMoveRequest {
                params: v5::SessionMoveRequestParams {
                    session_id: text(id),
                },
                payload: v5::LocationRef {
                    directory: text(directory.to_str().unwrap()),
                    workspace_id: None,
                },
            },
        )
        .await;
        assert_eq!(units(&error.message), message, "{}", directory.display());
        assert_eq!(
            world()
                .core
                .sessions
                .get(&sid(id))
                .unwrap()
                .unwrap()
                .location,
            before
        );
    }
    drop(client);
    server.shutdown().await.unwrap();
    fixture.close().await;
}

#[test]
fn every_session_ingress_descriptor_has_a_handler() {
    let dispatcher = ycoding_runtime::standard().unwrap();
    for operation in [
        "session.command",
        "session.shell",
        "session.skill",
        "session.skills",
        "session.resolveSkillConflict",
        "session.compact",
        "session.generate",
        "session.move",
        "session.switchAgent",
        "session.switchModel",
        "session.subagent.launch",
        "session.subagent.switchModel",
    ] {
        assert!(
            dispatcher.wired().contains(&operation),
            "{operation} is unregistered"
        );
    }
}
