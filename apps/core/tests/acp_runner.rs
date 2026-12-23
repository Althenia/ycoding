#![cfg(unix)]

use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::Path,
    sync::Arc,
    time::Duration,
};
use ycoding_core::{
    event_feed::{Data, Payload, Scope},
    process::guardrails::{Guardrails, Limits, Settings},
    resources::{
        agent, attachment_store, catalog::Catalog, credential, domain_state::DomainState, model,
        tool_output_store,
    },
    session::{
        autonomy::{ExecutionMode, Service as AutonomyService},
        run_coordinator::{Coordinator, Error, InterruptReason},
        runner::{AntigravityHost, Clock, Local, Services, WallClock},
        store::Service,
    },
    tools::{
        builtin::antigravity::CatalogSource,
        context::policy::LeafPolicy,
        policy::{Authority, permissions::Permissions},
        registry::{DynamicTool, Registry},
    },
};
use ycoding_schema::{
    DomainDecode, JsonObject, JsonValue, model::Ref, parse_json, permission, project_id::ProjectId,
    session,
};

#[path = "attachment_support/mod.rs"]
#[allow(dead_code)]
mod attachments;
#[path = "session_support/checkpoint.rs"]
mod checkpoint;
#[path = "filesystem_fixture.rs"]
#[allow(dead_code)]
mod filesystem_fixture;
#[path = "session_support/mod.rs"]
mod support;

#[derive(Clone, Copy, PartialEq, Eq)]
enum LaunchPolicy {
    Default,
    Review,
    ShellDeny,
    EscalationDeny,
    Ceiling,
    GuardrailDeny,
}

#[compio::test]
async fn sandboxed_antigravity_inference_and_probes_need_no_launch_prompts_or_grants() {
    sandboxed_launch(LaunchPolicy::Default).await;
}

#[compio::test]
async fn sandboxed_antigravity_native_inference_and_probes_are_not_shell_escalations() {
    sandboxed_launch(LaunchPolicy::EscalationDeny).await;
}

#[compio::test]
async fn sandboxed_antigravity_connect_respects_shell_review_rejection_and_cancel() {
    sandboxed_launch(LaunchPolicy::Review).await;
}

#[compio::test]
async fn sandboxed_antigravity_denies_and_ceilings_prevent_even_cold_discovery() {
    for policy in [
        LaunchPolicy::ShellDeny,
        LaunchPolicy::Ceiling,
        LaunchPolicy::GuardrailDeny,
    ] {
        sandboxed_launch(policy).await;
    }
}

#[compio::test]
async fn coordinator_child_native_model_launch_is_not_a_shell_command() {
    for mode in [ExecutionMode::FullAccess, ExecutionMode::Sandboxed] {
        launch(LaunchPolicy::Default, Some(mode)).await;
    }
    launch(LaunchPolicy::EscalationDeny, Some(ExecutionMode::Sandboxed)).await;
    for policy in [
        LaunchPolicy::Review,
        LaunchPolicy::ShellDeny,
        LaunchPolicy::Ceiling,
        LaunchPolicy::GuardrailDeny,
    ] {
        launch(policy, Some(ExecutionMode::FullAccess)).await;
    }
}

async fn sandboxed_launch(policy: LaunchPolicy) {
    launch(policy, None).await;
}

async fn launch(policy: LaunchPolicy, parent_mode: Option<ExecutionMode>) {
    use futures_util::FutureExt;
    use ycoding_core::session::autonomy::DecisionMode;
    use ycoding_schema::guardrail;
    let scenario = async {
        let fixture = filesystem_fixture::Fixture::new();
        let executable = fixture.write(
            ".local/bin/agy",
            format!(
                "#!/bin/sh\nprintf '%s\\n' launched >> '{}/all-launches'\nif [ \"$3\" = models ]; then\n  printf '%s\\n' 'gemini-4-neon-low    Gemini 4 Neon Low' 'gemini-4-neon    Gemini 4 Neon (High)'\n  exit 0\nfi\nexec 3>&1\nexec '{}' --ignored --exact acp_wire_agent --nocapture 1>&2\n",
                fixture.0.display(),
                std::env::current_exe().unwrap().display()
            ),
        );
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let store = support::store();
        let directory = fixture.0.to_str().unwrap();
        let mut row = support::record("ses_sandboxed_ag");
        row.directory = directory.into();
        let agent_id = if parent_mode.is_some() {
            "wittgenstein"
        } else {
            agent::DEFAULT_ID
        };
        row.agent = Some(agent_id.into());
        let roots = ycoding_core::resources::config::Roots::development(&fixture.0).unwrap();
        roots.seed_user_prompts().unwrap();
        let mut builtin =
            agent::builtin::catalog(&roots, ycoding_schema::session_scope::Scope::Bound)
                .unwrap()
                .into_iter()
                .find(|item| item.id.as_str() == Some(agent_id))
                .unwrap();
        let shell_rule = permission::Rule {
            action: "shell".into(),
            resource: format!("{} --settings *", executable.display()).into(),
            effect: permission::Effect(
                if policy == LaunchPolicy::Review {
                    "ask"
                } else {
                    "deny"
                }
                .into(),
            ),
        };
        match policy {
            LaunchPolicy::Default | LaunchPolicy::GuardrailDeny => (),
            LaunchPolicy::ShellDeny | LaunchPolicy::Review => builtin.permissions.push(shell_rule),
            LaunchPolicy::EscalationDeny => builtin.permissions.push(permission::Rule {
                action: "sandbox_escalation".into(),
                resource: executable.display().to_string().into(),
                effect: permission::Effect("deny".into()),
            }),
            LaunchPolicy::Ceiling => {
                row.permission =
                    Some(ycoding_store::session::Document::from_domain(&vec![shell_rule]).unwrap())
            }
        }
        store
            .submit(move |tx| {
                use ycoding_store::{
                    coordination::{Group, GroupTable},
                    session as tables,
                };
                if parent_mode.is_some() {
                    let (session_id, parent_id, state) =
                        ("ses_sandboxed_ag", "ses_project_master", "running");
                    let mut master = support::record(parent_id);
                    master.directory = row.directory.clone();
                    tables::SessionTable::put(tx, &master)?;
                    row.parent_id = Some(parent_id.into());
                    GroupTable::insert(
                        tx,
                        &Group {
                            id: "cgrp_ag".into(),
                            name: "Provider".into(),
                            revision: 1,
                            master_session_id: parent_id.into(),
                            concurrency: None,
                            delegated_decisions: None,
                            time_created: 1,
                            time_updated: 1,
                            outcome: None,
                        },
                    )?;
                    tables::SessionTable::put(tx, &row)?;
                    tables::TaskTable::put(
                        tx,
                        &tables::Task {
                            session_id: session_id.into(),
                            parent_id: parent_id.into(),
                            parent_assistant_message_id: Some("msg_parent".into()),
                            tool_call_id: Some(format!("call_{session_id}").as_str().into()),
                            source: Some(
                                ycoding_store::session::Document::from_domain(
                                    &ycoding_schema::tool_invocation::Source::Assistant(
                                        ycoding_schema::tool_invocation::AssistantSource {
                                            message_id: ycoding_schema::session_message::Id::new(
                                                "msg_parent",
                                            )
                                            .unwrap(),
                                            call_id: format!("call_{session_id}").as_str().into(),
                                        },
                                    ),
                                )
                                .unwrap(),
                            ),
                            invocation_id: Some(format!("call_{session_id}").as_str().into()),
                            input_id: format!("msg_input_{session_id}").as_str().into(),
                            description: "Work".into(),
                            agent: "wittgenstein".into(),
                            model: tables::Document::new(
                                parse_json(
                                    r#"{"providerID":"antigravity","id":"gemini-4-hydrogen"}"#,
                                )
                                .unwrap(),
                            )
                            .unwrap(),
                            prompt_digest: "0".repeat(64).as_str().into(),
                            background: 1,
                            delivery: "steer".into(),
                            state: state.into(),
                            progress: None,
                            progress_time: None,
                            question_id: None,
                            question: None,
                            question_data: None,
                            question_time: None,
                            usage_anchor: None,
                            attempt_started: 0,
                            owner_pid: None,
                            owner_started: None,
                            revision: 1,
                            time_created: 1,
                            time_updated: 1,
                        },
                    )?;
                } else {
                    tables::SessionTable::put(tx, &row)?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        let rules = builtin.permissions.clone();
        let authority = Authority {
            store: store.client(),
            agents: Arc::new(move |_| Some((agent_id.into(), rules.clone()))),
        };
        let (requests, asked) = async_channel::unbounded();
        let publish: ycoding_core::tools::policy::Publisher = Arc::new(move |event| {
            if matches!(event.type_, "permission.asked" | "guardrail.asked") {
                requests
                    .try_send(event.type_)
                    .map_err(|error| error.to_string())?;
            }
            Ok(())
        });
        let permissions = Permissions::new(
            authority.clone(),
            ProjectId::new("prj_one").unwrap(),
            publish.clone(),
        );
        let guardrails = Guardrails::new(
            authority,
            Settings {
                workdir: directory.into(),
                custom: Arc::new(move || {
                    if policy != LaunchPolicy::GuardrailDeny {
                        return vec![];
                    }
                    vec![ycoding_core::process::guardrails::CustomLayer {
                        rules: vec![guardrail::Rule {
                            id: "deny-acp".into(),
                            source: guardrail::RuleSource::Custom,
                            decision: guardrail::RuleDecision::Deny,
                            actions: vec!["shell".into()],
                            resources: vec!["* --settings *".into()],
                            reason: "No ACP connections".into(),
                            priority: ycoding_schema::schema::Int::new(0).unwrap(),
                        }],
                        invalid_files: vec![],
                    }]
                }),
                enabled: true,
                limits: Limits::default(),
            },
            publish,
        );
        let tools = Arc::new(Registry::new(
            Arc::new(tool_output_store::Store::new(&roots)),
            None,
            Default::default(),
            Arc::new(|left, right| left.cmp(right)),
        ));
        let clock = Arc::new(WallClock);
        let service = Service::new(store.client());
        let services = Services {
            generation: ycoding_core::generation_activity::Service::new(clock.now(), clock.nanos()),
            store: service.clone(),
            events: ycoding_core::event_feed::Feed::attach(&store.client()),
            location: ycoding_schema::location::Ref::decode(
                &parse_json(&json!({"directory":directory}).to_string()).unwrap(),
            )
            .unwrap(),
            models: Arc::new(model::Resolver::new(Catalog::new(Vec::new()))),
            agents: DomainState::new(agent::Service::new(vec![builtin])),
            credentials: credential::Service::new(store.client()),
            tools,
            attachments: Arc::new(
                attachment_store::Store::new(fixture.0.join("attachments")).unwrap(),
            ),
            instructions: vec![],
            analysis: None,
            clock,
            executor: Arc::new(ycoding_ai::route::Executor::new(
                ycoding_ai::route::Executor::http_client().unwrap(),
            )),
            compaction: Default::default(),
            guardrails: guardrails.clone(),
            helpers: Default::default(),
            skill_resolver: None,
            snapshots: None,
            configuration: None,
            image_analyzer: None,
            extensions: vec![],
            session_tools: None,
            claude: None,
            auth: None,
        };
        let autonomy = AutonomyService::new(store.client());
        if parent_mode == Some(ExecutionMode::FullAccess) {
            autonomy
                .set_execution(
                    &session::Id::new("ses_project_master").unwrap(),
                    ExecutionMode::FullAccess,
                )
                .await
                .unwrap();
        }
        let host = AntigravityHost::new(
            CatalogSource::local(
                executable.parent().unwrap().as_os_str().to_owned(),
                Some(fixture.0.clone()),
            ),
            Some(executable.clone()),
            LeafPolicy {
                permissions: permissions.clone(),
                guardrails,
            },
            autonomy.clone(),
        );
        let runner = Arc::new(Local::new(services).with_antigravity(host));
        let coordinator = Coordinator::new(runner.clone());
        let id = session::Id::new("ses_sandboxed_ag").unwrap();
        let model = Ref::decode(
            &parse_json(r#"{"providerID":"antigravity","id":"gemini-4-neon","variant":"low"}"#)
                .unwrap(),
        )
        .unwrap();
        runner
            .switch_model(&coordinator, &id, &model, None)
            .await
            .unwrap();
        let initial = autonomy.effective(&id).unwrap();
        assert_eq!(initial.permissions, DecisionMode::Manual);
        assert_eq!(
            initial.execution,
            parent_mode.unwrap_or(ExecutionMode::Sandboxed)
        );
        if parent_mode.is_some() {
            assert_eq!(
                permissions
                    .evaluate_effective(
                        &id,
                        Some(&agent_id.into()),
                        &"shell".into(),
                        &format!("{} --settings x acp", executable.display()).into()
                    )
                    .unwrap(),
                ycoding_core::tools::policy::Effect::Deny
            );
        }
        let launches = fixture.0.join("all-launches");
        let reply = fixture.0.join("followup");
        assert!(!launches.exists());
        let admit = async |name: &str, now| {
            checkpoint::admit(
                &service,
                "ses_sandboxed_ag",
                name,
                &format!("Follow-up at {directory}"),
                now,
            )
            .await;
        };
        admit("msg_ag_1", 4).await;
        if policy == LaunchPolicy::Review {
            for decision in ["reject", "cancel", "once"] {
                let run = ycoding_core::exec::spawn({
                    let coordinator = coordinator.clone();
                    let id = id.clone();
                    async move { coordinator.run(&id).await }
                });
                assert_eq!(asked.recv().await.unwrap(), "permission.asked");
                let pending = permissions.list();
                assert_eq!(pending.len(), 1);
                assert_eq!(pending[0].action.as_str(), Some("shell"));
                assert_eq!(pending[0].session_id, id);
                assert_eq!(pending[0].resources.len(), 1);
                assert!(
                    pending[0].resources[0]
                        .as_str()
                        .unwrap()
                        .starts_with(&format!("{} --settings ", executable.display()))
                );
                assert_eq!(fs::read_to_string(&launches).unwrap().lines().count(), 2);
                assert!(!reply.exists());
                if decision == "cancel" {
                    coordinator
                        .interrupt(&id, InterruptReason::User)
                        .await
                        .unwrap();
                    assert!(matches!(
                        run.await.unwrap(),
                        Err(Error::Interrupted(InterruptReason::User))
                    ));
                } else {
                    permissions
                        .reply(&pending[0].id, permission::Reply(decision.into()), None)
                        .unwrap();
                    assert_eq!(run.await.unwrap().is_ok(), decision == "once");
                }
                assert!(permissions.list().is_empty());
                assert_eq!(reply.exists(), decision == "once");
                assert_eq!(
                    service.pending_list(&id).unwrap().len(),
                    usize::from(decision != "once")
                );
            }
        } else {
            let exercise = async {
                let result = coordinator.run(&id).await;
                if !matches!(policy, LaunchPolicy::Default | LaunchPolicy::EscalationDeny) {
                    assert!(
                        result
                            .unwrap_err()
                            .to_string()
                            .contains("rejected the Antigravity launch")
                    );
                    assert_eq!(service.pending_list(&id).unwrap().len(), 1);
                    assert!(!launches.exists() && !reply.exists());
                    return;
                }
                result.unwrap();
                fs::remove_file(&reply).unwrap();
                admit("msg_ag_2", 5).await;
                coordinator.run(&id).await.unwrap();
                assert!(reply.exists());
                let before = fs::read_to_string(&launches).unwrap().lines().count();
                for variant in ["high", "low"] {
                    let mut target = model.clone();
                    target.variant = Some(variant.into());
                    runner
                        .switch_model(&coordinator, &id, &target, None)
                        .await
                        .unwrap();
                    assert_eq!(service.get(&id).unwrap().unwrap().model, Some(target));
                }
                assert_eq!(
                    fs::read_to_string(&launches).unwrap().lines().count(),
                    before + 2
                );
            };
            futures_util::select_biased! {
                event = asked.recv().fuse() => panic!("unexpected {event:?}: {:?}", permissions.list().iter().map(|p| &p.action).collect::<Vec<_>>()),
                () = exercise.fuse() => (),
            }
        }
        assert!(asked.try_recv().is_err());
        assert_eq!(autonomy.effective(&id).unwrap(), initial);
        assert!(
            store
                .snapshot()
                .unwrap()
                .scan::<ycoding_store::session::EventTable>(
                    std::ops::Bound::Unbounded,
                    std::ops::Bound::Unbounded,
                    500
                )
                .unwrap()
                .iter()
                .all(|event| event.type_.as_str() != Some("session.permission.approved.1"))
        );
        runner.shutdown().await;
        coordinator.shutdown().await.unwrap();
    };
    ycoding_core::exec::timeout(Duration::from_secs(30), scenario)
        .await
        .unwrap();
}

#[test]
fn interrupting_a_parked_acp_prompt_cancels_only_its_own_session() {
    parked_acp_prompt(ParkedInput::None);
}

#[test]
fn a_new_steer_cancels_parked_acp_before_delivering_the_tool_result() {
    parked_acp_prompt(ParkedInput::Steer);
}

#[test]
fn parked_acp_delivers_tool_results_and_carries_context_into_the_next_user_prompt() {
    for source in ["team-view", "session-state"] {
        parked_acp_prompt(ParkedInput::Observation(source));
    }
}

enum ParkedInput {
    None,
    Steer,
    Observation(&'static str),
}

fn parked_acp_prompt(input: ParkedInput) {
    compio::runtime::Runtime::new()
        .unwrap()
        .block_on(exercise_parked_acp_prompt(input));
}

async fn exercise_parked_acp_prompt(input: ParkedInput) {
    ycoding_core::exec::timeout(Duration::from_secs(15), async {
        let fixture = filesystem_fixture::Fixture::new();
        let executable = fixture.write("agent", format!("#!/bin/sh\nif [ \"$3\" = models ]; then\n  printf '%s\\n' 'gemini-4-neon-low    Gemini 4 Neon Low' 'gemini-4-neon    Gemini 4 Neon (High)'\n  exit 0\nfi\nexec 3>&1\nexec '{}' --ignored --exact acp_wire_agent --nocapture 1>&2\n", std::env::current_exe().unwrap().display()));
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let store = support::store();
        let directory = fixture.0.to_str().unwrap();
        let rows = ["ses_one", "ses_two"].map(|id| {
            let mut row = support::record(id);
            row.directory = directory.into();
            row.agent = Some("build".into());
            row
        });
        store.submit(move |tx| {
            for row in rows { ycoding_store::session::SessionTable::put(tx, &row)?; }
            Ok(())
        }).unwrap().await.unwrap();

        let rules = permission::Ruleset::decode(&parse_json(r#"[{"action":"*","resource":"*","effect":"allow"}]"#).unwrap()).unwrap();
        let authority = Authority { store: store.client(), agents: Arc::new(move |_| Some(("build".into(), rules.clone()))) };
        let publish: ycoding_core::tools::policy::Publisher = Arc::new(|_| Ok(()));
        let permissions = Permissions::new(authority.clone(), ProjectId::new("prj_one").unwrap(), publish.clone());
        let guardrails = Guardrails::new(authority, Settings {
            workdir: directory.into(),
            custom: Arc::new(Vec::new),
            enabled: false,
            limits: Limits::default(),
        }, publish);
        let tools = Arc::new(Registry::new(Arc::new(tool_output_store::Store::new(&ycoding_core::resources::config::Roots::development(&fixture.0).unwrap())), None, Default::default(), Arc::new(|left, right| left.cmp(right))));
        let (started, entered) = async_channel::unbounded();
        let release = Arc::new(maitake_sync::WaitQueue::new());
        let finish = release.clone();
        let _tool = tools.register(vec![("fixture_wait".into(), Arc::new(DynamicTool::new("Wait for the fixture", parse_json(r#"{"type":"object","properties":{}}"#).unwrap(), None, None, move |_, context| {
            let finish = finish.clone();
            let id = context.session_id.clone();
            started.try_send(id).unwrap();
            Box::pin(async move {
                let _ = finish.wait().await;
                Ok(ycoding_ai::llm::ToolOutput { structured: ycoding_schema::JsonValue::Object(JsonObject::new()), content: vec![] })
            })
        })))], ycoding_core::tools::registry::Options::direct()).unwrap();
        let clock = Arc::new(WallClock);
        let service = Service::new(store.client());
        let services = Services {
            generation: ycoding_core::generation_activity::Service::new(clock.now(), clock.nanos()),
            store: service.clone(), events: ycoding_core::event_feed::Feed::attach(&store.client()),
            location: ycoding_schema::location::Ref::decode(&parse_json(&json!({"directory":directory}).to_string()).unwrap()).unwrap(),
            models: Arc::new(model::Resolver::new(Catalog::new(Vec::new()))),
            agents: DomainState::new(agent::Service::new(vec![agent::empty("build".into())])),
            credentials: credential::Service::new(store.client()), tools,
            attachments: Arc::new(attachment_store::Store::new(fixture.0.join("attachments")).unwrap()), instructions: vec![], analysis: None, clock,
            executor: Arc::new(ycoding_ai::route::Executor::new(ycoding_ai::route::Executor::http_client().unwrap())),
            compaction: Default::default(), guardrails: guardrails.clone(), helpers: Default::default(), skill_resolver: None, snapshots: None,
            configuration: None, image_analyzer: None, extensions: vec![], session_tools: None, claude: None, auth: None,
        };
        let two = session::Id::new("ses_two").unwrap();
        let updated = Arc::new(maitake_sync::WaitQueue::new());
        let diagnostics = services.events.subscribe_types(Scope::Session(two.clone()), &["session.diagnostics.updated"], {
            let updated = updated.clone();
            move || updated.wake()
        }).unwrap();
        let autonomy = AutonomyService::new(store.client());
        let host = AntigravityHost::new(CatalogSource::new(Some(executable.clone()), Some(fixture.0.clone())), Some(executable), LeafPolicy { permissions, guardrails }, autonomy.clone());
        let runner = Arc::new(Local::new(services).with_antigravity(host));
        let coordinator = Coordinator::new(runner.clone());
        let one = session::Id::new("ses_one").unwrap();
        for id in [&one, &two] {
            autonomy.set_execution(id, ExecutionMode::FullAccess).await.unwrap();
        }
        let context = || service.diagnostics(&two, None, &ycoding_core::generation_activity::Service::new(0, 0))
            .unwrap().map(|info| info.context.total.get());
        let model = Ref::decode(&parse_json(r#"{"providerID":"antigravity","id":"gemini-4-neon","variant":"low"}"#).unwrap()).unwrap();
        for (id, message, role) in [(&one, "msg_hold_one", "cancelled fixture"), (&two, "msg_hold_two", "sibling fixture")] {
            runner.switch_model(&coordinator, id, &model, None).await.unwrap();
            service.admit(ycoding_core::session::pending::Request {
                id: ycoding_schema::session_message::Id::new(message).unwrap(),
                session_id: id.clone(),
                input: ycoding_schema::session_pending::Message::decode(&parse_json(&json!({"type":"user","data":{"text":format!("{role} at {}", fixture.0.display())},"delivery":"steer"}).to_string()).unwrap()).unwrap(),
                event_id: ycoding_schema::event::Id::new(format!("evt_{message}")).unwrap(),
                created: 4,
            }).await.unwrap();
        }
        let first = ycoding_core::exec::spawn({ let coordinator = coordinator.clone(); let one = one.clone(); async move { coordinator.run(&one).await } });
        let second = ycoding_core::exec::spawn({ let coordinator = coordinator.clone(); let two = two.clone(); async move { coordinator.run(&two).await } });
        let mut waiting = [entered.recv().await.unwrap(), entered.recv().await.unwrap()];
        waiting.sort();
        assert_eq!(waiting, [one.clone(), two.clone()]);
        if matches!(input, ParkedInput::Observation(_)) {
            loop {
                if let Some(item) = diagnostics.next().unwrap() {
                    let Payload::Ephemeral(event) = &item.payload else { panic!("expected live diagnostics") };
                    let Data::SessionDiagnosticsUpdated(sample) = &event.data else { panic!("expected context diagnostics") };
                    assert_eq!(sample.diagnostics.context.total.get(), 41);
                    break;
                }
                let _ = updated.wait().await;
            }
        }
        coordinator.interrupt(&one, InterruptReason::User).await.unwrap();
        assert!(matches!(first.await.unwrap(), Err(Error::Interrupted(InterruptReason::User))));
        assert_eq!(fs::read_to_string(fixture.0.join("cancelled")).unwrap(), "cancel acknowledged and session closed\n");
        assert!(!second.is_finished());
        match input {
            ParkedInput::None => {}
            ParkedInput::Steer => checkpoint::admit(&service, "ses_two", "msg_steer", "Stop and replace the previous directive", 5).await,
            ParkedInput::Observation(source) => checkpoint::publish(&service, "ses_two", "session.context.observed.1", 5, &format!(r#", "source": "{source}", "text": "Synthetic parked context""#)).await,
        }
        release.wake();
        let result = second.await.unwrap();
        if matches!(input, ParkedInput::Steer) {
            result.unwrap();
            assert_eq!(
                fs::read_to_string(fixture.0.join("sibling")).unwrap(),
                "cancel acknowledged and session closed\n"
            );
            assert!(fixture.0.join("steered").exists());
            assert!(!fixture.0.join("followup").exists());
            coordinator.shutdown().await.unwrap();
            return;
        }
        result.unwrap();
        assert_eq!(fs::read_to_string(fixture.0.join("sibling")).unwrap(), "tool result received\n");
        assert_eq!(context(), Some(41));
        let requests = ycoding_store::resources::requests(
            &store.snapshot().unwrap(), two.as_lossless(), ycoding_store::IndexOrder::Ascending, None, 10,
        ).unwrap();
        assert_eq!(requests.len(), 2);
        let [initial, final_request] = requests.as_slice() else { unreachable!() };
        let initial = initial.record.tokens.domain().unwrap();
        assert_eq!((initial.input.get(), initial.cache.read.get(), initial.output.get()), (0.0, 0.0, 0.0));
        let usage = final_request.record.tokens.domain().unwrap();
        assert_eq!((usage.input.get(), usage.cache.read.get(), usage.output.get(), usage.reasoning.get()), (160.0, 40.0, 16.0, 6.0));
        assert_eq!(final_request.record.cache_read_reported, Some(1));
        if let ParkedInput::Observation(source) = input {
            let followup = format!("Follow-up at {directory}");
            checkpoint::admit(&service, "ses_two", "msg_followup", &followup, 6).await;
            coordinator.run(&two).await.unwrap();
            assert_eq!(context(), Some(99));
            let sent: Value = serde_json::from_str(&fs::read_to_string(fixture.0.join("followup")).unwrap()).unwrap();
            let (history, current) = sent["prompt"].as_str().unwrap().split_once("\n\nCurrent user request:\n").expect("deferred context requires a fresh ACP Session for the next user prompt");
            assert_eq!(current, followup);
            match source {
                "team-view" => assert!(history.contains("Synthetic parked context")),
                "session-state" => assert!(sent["system"].as_str().unwrap().contains("Synthetic parked context")),
                _ => unreachable!(),
            }
        }
        coordinator.shutdown().await.unwrap();
    }).await.unwrap();
}

#[test]
fn acp_image_attachments_reach_the_agent_as_image_blocks_or_in_order_notices_without_the_capability()
 {
    for negotiated in [true, false] {
        compio::runtime::Runtime::new()
            .unwrap()
            .block_on(exercise_acp_image_prompt(negotiated));
    }
}

async fn exercise_acp_image_prompt(negotiated: bool) {
    ycoding_core::exec::timeout(Duration::from_secs(15), async {
        let fixture = filesystem_fixture::Fixture::new();
        let record = fixture.0.join("prompts");
        let executable = fixture.write("agent", format!("#!/bin/sh\nif [ \"$3\" = models ]; then\n  printf '%s\\n' 'gemini-4-neon-low    Gemini 4 Neon Low' 'gemini-4-neon    Gemini 4 Neon (High)'\n  exit 0\nfi\nexec 3>&1\nACP_FIXTURE_IMAGES={} ACP_FIXTURE_RECORD='{}' exec '{}' --ignored --exact acp_image_agent --nocapture 1>&2\n", negotiated, record.display(), std::env::current_exe().unwrap().display()));
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let store = support::store();
        let directory = fixture.0.to_str().unwrap();
        let mut row = support::record("ses_image");
        row.directory = directory.into();
        row.agent = Some("build".into());
        store.submit(move |tx| { ycoding_store::session::SessionTable::put(tx, &row)?; Ok(()) }).unwrap().await.unwrap();
        let rules = permission::Ruleset::decode(&parse_json(r#"[{"action":"*","resource":"*","effect":"allow"}]"#).unwrap()).unwrap();
        let authority = Authority { store: store.client(), agents: Arc::new(move |_| Some(("build".into(), rules.clone()))) };
        let publish: ycoding_core::tools::policy::Publisher = Arc::new(|_| Ok(()));
        let permissions = Permissions::new(authority.clone(), ProjectId::new("prj_one").unwrap(), publish.clone());
        let guardrails = Guardrails::new(authority, Settings { workdir: directory.into(), custom: Arc::new(Vec::new), enabled: false, limits: Limits::default() }, publish);
        let tools = Arc::new(Registry::new(Arc::new(tool_output_store::Store::new(&ycoding_core::resources::config::Roots::development(&fixture.0).unwrap())), None, Default::default(), Arc::new(|left, right| left.cmp(right))));
        let attachments = attachment_store::Store::new(fixture.0.join("attachments")).unwrap();
        let images = [("shot.png", "image/png", attachments::PNG.to_vec()), ("animated.gif", "image/gif", attachments::ANIMATED_GIF.to_vec())];
        let stored = images.iter().map(|(_, _, bytes)| attachments.import(bytes).unwrap()).collect::<Vec<_>>();
        let clock = Arc::new(WallClock);
        let service = Service::new(store.client());
        let services = Services {
            generation: ycoding_core::generation_activity::Service::new(clock.now(), clock.nanos()),
            store: service.clone(), events: ycoding_core::event_feed::Feed::attach(&store.client()),
            location: ycoding_schema::location::Ref::decode(&parse_json(&json!({"directory":directory}).to_string()).unwrap()).unwrap(),
            models: Arc::new(model::Resolver::new(Catalog::new(Vec::new()))),
            agents: DomainState::new(agent::Service::new(vec![agent::empty("build".into())])),
            credentials: credential::Service::new(store.client()), tools,
            attachments: Arc::new(attachments), instructions: vec![], analysis: None, clock,
            executor: Arc::new(ycoding_ai::route::Executor::new(ycoding_ai::route::Executor::http_client().unwrap())),
            compaction: Default::default(), guardrails: guardrails.clone(), helpers: Default::default(), skill_resolver: None, snapshots: None,
            configuration: None, image_analyzer: None, extensions: vec![], session_tools: None, claude: None, auth: None,
        };
        let autonomy = AutonomyService::new(store.client());
        let host = AntigravityHost::new(CatalogSource::new(Some(executable.clone()), Some(fixture.0.clone())), Some(executable), LeafPolicy { permissions, guardrails }, autonomy.clone());
        let runner = Arc::new(Local::new(services).with_antigravity(host));
        let coordinator = Coordinator::new(runner.clone());
        let id = session::Id::new("ses_image").unwrap();
        autonomy.set_execution(&id, ExecutionMode::FullAccess).await.unwrap();
        let model = Ref::decode(&parse_json(r#"{"providerID":"antigravity","id":"gemini-4-neon","variant":"low"}"#).unwrap()).unwrap();
        runner.switch_model(&coordinator, &id, &model, None).await.unwrap();
        let files = images.iter().zip(&stored).map(|((name, mime, _), content)| json!({
            "content": serde_json::from_str::<Value>(&ycoding_schema::stringify_json(&ycoding_schema::DomainEncode::encode(content))).unwrap(),
            "mime": mime,
            "name": name,
        })).collect::<Vec<_>>();
        service.admit(ycoding_core::session::pending::Request {
            id: ycoding_schema::session_message::Id::new("msg_image").unwrap(),
            session_id: id.clone(),
            input: ycoding_schema::session_pending::Message::decode(&parse_json(&json!({"type":"user","data":{"text":"Describe the attachments","files":files},"delivery":"steer"}).to_string()).unwrap()).unwrap(),
            event_id: ycoding_schema::event::Id::new("evt_msg_image").unwrap(),
            created: 4,
        }).await.unwrap();
        let outcome = coordinator.run(&id).await;
        let snapshot = store.client().snapshot().unwrap();
        let user = ycoding_core::session::history::latest(&snapshot, &id, "user").unwrap().unwrap_or_else(|| panic!("negotiated={negotiated}: {outcome:?}"));
        let ycoding_schema::session_message::Info::User(user) = user else { panic!("expected the admitted user message") };
        assert_eq!(
            user.files.unwrap_or_default().into_iter().map(|file| (file.content, file.mime)).collect::<Vec<_>>(),
            stored.iter().zip(&images).map(|(content, (_, mime, _))| (content.clone(), (*mime).into())).collect::<Vec<_>>(),
            "the attachments stay in durable history"
        );
        let assistant = ycoding_core::session::history::latest(&snapshot, &id, "assistant").unwrap().map(|message| ycoding_schema::stringify_json(&ycoding_schema::DomainEncode::encode(&message)));
        drop(snapshot);
        let prompts = fs::read_to_string(&record).unwrap_or_default().lines().map(|line| serde_json::from_str::<Value>(line).unwrap()).collect::<Vec<_>>();
        outcome.unwrap_or_else(|error| panic!("negotiated={negotiated}: {error:?}"));
        assert!(assistant.unwrap().contains("Image reply complete"));
        assert_eq!(prompts.len(), 1);
        let blocks = prompts[0].as_array().unwrap();
        assert_eq!(blocks[0]["type"], "text");
        let text = blocks[0]["text"].as_str().unwrap();
        assert!(text.contains("Describe the attachments"));
        if negotiated {
            assert_eq!(blocks.len(), 3, "{blocks:?}");
            for (block, (_, mime, bytes)) in blocks[1..].iter().zip(&images) {
                assert_eq!(block, &json!({"type":"image","data":attachments::base64(bytes),"mimeType":mime}));
            }
            assert!(!text.contains("Image Analysis"), "{text}");
        } else {
            assert_eq!(blocks.len(), 1, "no image block reaches an agent without the image capability: {blocks:?}");
            let mut previous = 0;
            for ((name, mime, _), content) in images.iter().zip(&stored) {
                let notice = format!(
                    "[Image Analysis: {name} ({mime}) — FAILED]\nAutomated vision analysis failed: image analyzer not configured\nFallback: image could not be analyzed, but metadata is preserved below.\nSHA-256: {}",
                    content.digest.0.as_str().unwrap()
                );
                let at = text.find(&notice).unwrap_or_else(|| panic!("missing notice for {name}: {text}"));
                assert!(at >= previous, "notices keep attachment order");
                previous = at;
            }
        }
        coordinator.shutdown().await.unwrap();
    }).await.unwrap();
}

#[test]
fn an_acp_turn_over_the_measured_window_is_refused_before_it_is_sent_though_the_configured_window_fits()
 {
    let fitting = format!("FITS-MARKER {}", "lorem ".repeat(5_300));
    let oversized = format!("OVERSIZED-MARKER {}", "lorem ".repeat(16_000));
    let floor = text_tokens(&["Opening request", &fitting, &oversized]);
    compio::runtime::Runtime::new()
        .unwrap()
        .block_on(exercise_measured_window(
            "ACP_FIXTURE_ACTIVE_SIZE=20000 ACP_FIXTURE_FIRST_PROMPT_USED=0",
            vec![
                ("msg_window_small", "Opening request".to_owned()),
                ("msg_window_fits", fitting),
            ],
            oversized,
            Expect {
                measured: 20_000,
                configured: 100_000,
                floor,
                compaction: false,
                over_prompt_limit: false,
            },
        ));
}

const CONFIGURED_WINDOW: i64 = 500_000;
const MEASURED_WINDOW: i64 = 350_000;
const COMPACTION_SAFETY_MARGIN: i64 = 4_096;
const MAX_COMPACTION_RESTARTS: usize = 8;
const PROMPT_BYTE_CAP: usize = 180_000;

struct Expect {
    measured: i64,
    configured: i64,
    floor: i64,
    compaction: bool,
    over_prompt_limit: bool,
}

fn text_tokens(texts: &[&str]) -> i64 {
    texts.iter().map(|text| text.len() as i64).sum::<i64>() / 4
}

fn refused_by_the_budget(error: &Error, measured: i64, configured: i64, estimate: i64) {
    let message = error.to_string();
    let (pressure, cap) = message
        .split("The request exceeds the input budget of ")
        .nth(1)
        .and_then(|rest| rest.split(" tokens").next())
        .and_then(|pair| pair.split_once('/'))
        .and_then(|(pressure, cap)| Some((pressure.parse::<i64>().ok()?, cap.parse::<i64>().ok()?)))
        .unwrap_or_else(|| {
            panic!("expected only the context-limit budget refusal, got: {message}")
        });
    assert_eq!(
        cap,
        measured - COMPACTION_SAFETY_MARGIN,
        "the cap follows the measured window, not the configured {configured}: {message}"
    );
    assert!(
        (estimate..configured - COMPACTION_SAFETY_MARGIN).contains(&pressure),
        "the estimate fits the configured window but not the measured one: {message}"
    );
}

#[test]
fn a_measured_350k_window_without_a_usage_sample_refuses_an_estimated_400k_turn_before_dispatch_and_sends_the_fitting_turn_once()
 {
    let fitting = format!("FITS-MARKER {}FITS-MARKER", "lorem ".repeat(29_000));
    let oversized = format!("OVERSIZED-MARKER {}", "lorem ".repeat(238_000));
    assert!(
        fitting.len() < 180_000,
        "the fitting prompt is never cut by the prompt byte cap"
    );
    let tokens = text_tokens(&["Opening request", &fitting, &oversized]);
    assert!(
        (400_000..CONFIGURED_WINDOW - COMPACTION_SAFETY_MARGIN).contains(&tokens),
        "the three prompts alone estimate {tokens} tokens"
    );
    assert!(
        oversized.len() as i64 / 4 > MEASURED_WINDOW - COMPACTION_SAFETY_MARGIN,
        "the oversized prompt alone exceeds the measured input cap, so no compaction can make it fit"
    );
    compio::runtime::Runtime::new()
        .unwrap()
        .block_on(exercise_measured_window(
            "ACP_FIXTURE_CAPACITY_SIZE=500000 ACP_FIXTURE_ACTIVE_SIZE=350000 ACP_FIXTURE_FIRST_PROMPT_USED=1000",
            vec![
                ("msg_window_small", "Opening request".to_owned()),
                ("msg_window_fits", fitting),
            ],
            oversized,
            Expect {
                measured: MEASURED_WINDOW,
                configured: CONFIGURED_WINDOW,
                floor: 400_000,
                compaction: true,
                over_prompt_limit: true,
            },
        ));
}

async fn exercise_measured_window(
    agent_environment: &str,
    turns: Vec<(&'static str, String)>,
    oversized: String,
    expect: Expect,
) {
    ycoding_core::exec::timeout(Duration::from_secs(20), async {
        let fixture = filesystem_fixture::Fixture::new();
        let record = fixture.0.join("prompts");
        let executable = fixture.write("agent", format!("#!/bin/sh\nif [ \"$3\" = models ]; then\n  printf '%s\\n' 'gemini-4-neon-low    Gemini 4 Neon Low' 'gemini-4-neon    Gemini 4 Neon (High)'\n  exit 0\nfi\nexec 3>&1\nACP_FIXTURE_IMAGES=false {} ACP_FIXTURE_RECORD='{}' exec '{}' --ignored --exact acp_image_agent --nocapture 1>&2\n", agent_environment, record.display(), std::env::current_exe().unwrap().display()));
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let store = support::store();
        let directory = fixture.0.to_str().unwrap();
        let mut row = support::record("ses_window");
        row.directory = directory.into();
        row.agent = Some("build".into());
        store.submit(move |tx| { ycoding_store::session::SessionTable::put(tx, &row)?; Ok(()) }).unwrap().await.unwrap();
        let rules = permission::Ruleset::decode(&parse_json(r#"[{"action":"*","resource":"*","effect":"allow"}]"#).unwrap()).unwrap();
        let authority = Authority { store: store.client(), agents: Arc::new(move |_| Some(("build".into(), rules.clone()))) };
        let publish: ycoding_core::tools::policy::Publisher = Arc::new(|_| Ok(()));
        let permissions = Permissions::new(authority.clone(), ProjectId::new("prj_one").unwrap(), publish.clone());
        let guardrails = Guardrails::new(authority, Settings { workdir: directory.into(), custom: Arc::new(Vec::new), enabled: false, limits: Limits::default() }, publish);
        let tools = Arc::new(Registry::new(Arc::new(tool_output_store::Store::new(&ycoding_core::resources::config::Roots::development(&fixture.0).unwrap())), None, Default::default(), Arc::new(|left, right| left.cmp(right))));
        let clock = Arc::new(WallClock);
        let service = Service::new(store.client());
        let services = Services {
            generation: ycoding_core::generation_activity::Service::new(clock.now(), clock.nanos()),
            store: service.clone(), events: ycoding_core::event_feed::Feed::attach(&store.client()),
            location: ycoding_schema::location::Ref::decode(&parse_json(&json!({"directory":directory}).to_string()).unwrap()).unwrap(),
            models: Arc::new(model::Resolver::new(Catalog::new(Vec::new()))),
            agents: DomainState::new(agent::Service::new(vec![agent::empty("build".into())])),
            credentials: credential::Service::new(store.client()), tools,
            attachments: Arc::new(attachment_store::Store::new(fixture.0.join("attachments")).unwrap()), instructions: vec![], analysis: None, clock,
            executor: Arc::new(ycoding_ai::route::Executor::new(ycoding_ai::route::Executor::http_client().unwrap())),
            compaction: Default::default(), guardrails: guardrails.clone(), helpers: Default::default(), skill_resolver: None, snapshots: None,
            configuration: None, image_analyzer: None, extensions: vec![], session_tools: None, claude: None, auth: None,
        };
        let autonomy = AutonomyService::new(store.client());
        let host = AntigravityHost::new(CatalogSource::new(Some(executable.clone()), Some(fixture.0.clone())), Some(executable), LeafPolicy { permissions, guardrails }, autonomy.clone());
        let runner = Arc::new(Local::new(services).with_antigravity(host));
        let coordinator = Coordinator::new(runner.clone());
        let id = session::Id::new("ses_window").unwrap();
        autonomy.set_execution(&id, ExecutionMode::FullAccess).await.unwrap();
        let model = Ref::decode(&parse_json(r#"{"providerID":"antigravity","id":"gemini-4-neon","variant":"low"}"#).unwrap()).unwrap();
        runner.switch_model(&coordinator, &id, &model, None).await.unwrap();
        let prompts = || fs::read_to_string(&record).unwrap_or_default().lines().map(str::to_owned).collect::<Vec<_>>();
        let sent = turns.len();
        for (turn, (name, text)) in turns.into_iter().enumerate() {
            let marker = text.split(' ').next().unwrap().to_owned();
            checkpoint::admit(&service, "ses_window", name, &text, 4 + turn as i64).await;
            coordinator.run(&id).await.unwrap_or_else(|error| panic!("{name} must be sent: {error}"));
            assert_eq!(prompts().len(), turn + 1, "{name} is sent exactly once");
            assert!(prompts()[turn].contains(&marker), "{name} reaches the agent");
        }
        assert!(
            prompts().iter().all(|prompt| !prompt.contains("OVERSIZED-MARKER")),
            "nothing oversized has been sent before the refused turn"
        );
        let events = || {
            let snapshot = store.snapshot().unwrap();
            let mut events: Vec<_> = snapshot
                .scan::<ycoding_store::session::EventTable>(std::ops::Bound::Unbounded, std::ops::Bound::Unbounded, 500)
                .unwrap()
                .into_iter()
                .filter(|event| event.aggregate_id.as_str() == Some("ses_window"))
                .collect();
            events.sort_by_key(|event| event.seq);
            events
        };
        let before = events().last().map_or(0, |event| event.seq);
        checkpoint::admit(&service, "ses_window", "msg_window_over", &oversized, 4 + sent as i64).await;
        let outcome = coordinator.run(&id).await;
        let turn: Vec<_> = events().into_iter().filter(|event| event.seq > before).collect();
        let jobs = |kind: &str| -> Vec<(i64, String)> {
            turn.iter()
                .filter(|event| event.type_.as_str() == Some(kind))
                .map(|event| {
                    let JsonValue::Object(data) = &event.data else {
                        panic!("{kind} carries an object payload");
                    };
                    assert_eq!(
                        data.get(&"sessionID".into()),
                        Some(&JsonValue::String("ses_window".into())),
                        "{kind} belongs to the session under test"
                    );
                    let Some(JsonValue::String(job)) = data.get(&"jobID".into()) else {
                        panic!("{kind} names its job with a string jobID: {data:?}");
                    };
                    (event.seq, job.as_str().unwrap().to_owned())
                })
                .collect()
        };
        let admitted = jobs("session.compaction.admitted.2");
        let ended = jobs("session.compaction.ended.2");
        let failed = jobs("session.compaction.failed.2");
        assert!(
            admitted.len() <= MAX_COMPACTION_RESTARTS,
            "{} compactions were admitted for one turn",
            admitted.len()
        );
        for (admitted_at, job) in &admitted {
            let settlements = ended.iter().chain(&failed).filter(|(settled_at, other)| other == job && settled_at > admitted_at).count();
            assert_eq!(settlements, 1, "admitted job {job} settles exactly once (admitted {admitted:?}, ended {ended:?}, failed {failed:?})");
        }
        for (ended_at, job) in &ended {
            assert!(
                admitted.iter().any(|(admitted_at, other)| other == job && admitted_at < ended_at),
                "ended job {job} was admitted earlier in this turn (admitted {admitted:?})"
            );
        }
        match outcome {
            Err(refusal) => {
                if expect.over_prompt_limit {
                    assert!(
                        refusal
                            .to_string()
                            .ends_with("the user message exceeds the provider prompt limit"),
                        "a message over the provider input limit is refused for that reason: {refusal}"
                    );
                } else {
                    refused_by_the_budget(&refusal, expect.measured, expect.configured, expect.floor);
                }
                assert!(
                    prompts().len() <= sent + MAX_COMPACTION_RESTARTS,
                    "the refused turn dispatches at most one compaction prompt per restart"
                );
                assert!(
                    prompts().iter().all(|prompt| !prompt.contains("OVERSIZED-MARKER")),
                    "nothing over the measured window reaches the agent when the gate refuses"
                );
            }
            Ok(()) => {
                assert!(
                    expect.compaction,
                    "the turn over the measured {} window must be refused, not dispatched",
                    expect.measured
                );
                let lines = prompts();
                for line in &lines {
                    serde_json::from_str::<Value>(line).unwrap_or_else(|error| panic!("a recorded prompt is complete JSON: {error}"));
                }
                let marked: Vec<usize> = (0..lines.len()).filter(|index| lines[*index].contains("OVERSIZED-MARKER")).collect();
                assert_eq!(marked.len(), 1, "the compacted turn reaches the agent once");
                assert_eq!(marked[0], lines.len() - 1, "the marked prompt is the last prompt the agent received");
                assert!(failed.is_empty(), "no compaction of the dispatched turn failed: {failed:?}");
                assert!(
                    !ended.is_empty(),
                    "a compaction admitted and ended for this turn (admitted {admitted:?}) precedes the dispatch"
                );
                let dispatch = turn
                    .iter()
                    .rev()
                    .find(|event| event.type_.as_str() == Some("session.step.started.1"))
                    .map(|event| event.seq)
                    .expect("the turn that reached the agent recorded its step start");
                assert!(
                    ended.iter().all(|(at, _)| *at < dispatch),
                    "every compaction of this turn ended ({ended:?}) before the step that dispatched the marked prompt started ({dispatch})"
                );
                let bytes: usize = serde_json::from_str::<Value>(&lines[marked[0]])
                    .unwrap()
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|block| block["text"].as_str())
                    .map(str::len)
                    .sum();
                assert!(bytes <= PROMPT_BYTE_CAP, "the marked prompt carries {bytes} text bytes, over the {PROMPT_BYTE_CAP} cap");
            }
        }
        coordinator.shutdown().await.unwrap();
    }).await.unwrap();
}

#[test]
#[ignore = "stdio peer launched by the ACP image attachment case"]
fn acp_image_agent() {
    let images = std::env::var("ACP_FIXTURE_IMAGES").unwrap() == "true";
    let record = std::env::var("ACP_FIXTURE_RECORD").unwrap();
    let mut out = File::options().write(true).open("/dev/fd/3").unwrap();
    for line in std::io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let params = &request["params"];
        let result = match request["method"].as_str() {
            Some("initialize") => {
                json!({"protocolVersion":1,"agentCapabilities":{"promptCapabilities":{"image":images},"sessionCapabilities":{"close":{}},"_meta":{"antigravity":{"tier":true,"systemPrompt":{"append":true}}}}})
            }
            Some("session/new") => {
                let bridged = params["mcpServers"]
                    .as_array()
                    .is_some_and(|servers| !servers.is_empty());
                json!({"sessionId":if bridged {"active"} else {"capacity"},"_meta":{"antigravity":{"tier":{"id":"g1-pro-tier","name":"Google AI Pro"}}}})
            }
            Some("session/set_config_option") => {
                let selected = if params["configId"] == "thought_level" {
                    "low"
                } else {
                    "high"
                };
                let options = [("model", "gemini-4-neon"), ("thought_level", selected)].map(|(id, value)| json!({"id":id,"name":id,"type":"select","currentValue":value,"options":[{"value":value,"name":value}]}));
                let size = fixture_number(if params["sessionId"] == "active" {
                    "ACP_FIXTURE_ACTIVE_SIZE"
                } else {
                    "ACP_FIXTURE_CAPACITY_SIZE"
                })
                .unwrap_or(100000);
                for update in [
                    json!({"sessionUpdate":"config_option_update","configOptions":options}),
                    json!({"sessionUpdate":"usage_update","used":0,"size":size}),
                ] {
                    write_json(
                        &mut out,
                        json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":params["sessionId"],"update":update}}),
                    );
                }
                json!({"configOptions":options})
            }
            Some("session/prompt") => {
                let first = fs::read_to_string(&record).unwrap_or_default().is_empty();
                let mut file = File::options()
                    .create(true)
                    .append(true)
                    .open(&record)
                    .unwrap();
                writeln!(file, "{}", params["prompt"]).unwrap();
                if let Some(used) =
                    fixture_number("ACP_FIXTURE_FIRST_PROMPT_USED").filter(|_| first)
                {
                    let size = fixture_number("ACP_FIXTURE_ACTIVE_SIZE").unwrap_or(100000);
                    write_json(
                        &mut out,
                        json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":params["sessionId"],"update":{"sessionUpdate":"usage_update","used":used,"size":size}}}),
                    );
                }
                write_json(
                    &mut out,
                    json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":params["sessionId"],"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Image reply complete"}}}}),
                );
                json!({"stopReason":"end_turn"})
            }
            Some("session/cancel") => continue,
            Some(_) => json!({}),
            None => continue,
        };
        write_json(
            &mut out,
            json!({"jsonrpc":"2.0","id":request["id"],"result":result}),
        );
    }
}

#[test]
#[ignore = "stdio peer launched by the parked ACP interruption case"]
fn acp_wire_agent() {
    let mut out = File::options().write(true).open("/dev/fd/3").unwrap();
    let mut mcp = None;
    let mut completed = None;
    let mut pending = None;
    let mut marker = None;
    let mut connection = None;
    let mut system = Value::Null;
    for line in std::io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let params = &request["params"];
        let result = match request["method"].as_str() {
            Some("initialize") => {
                json!({"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"close":{}},"_meta":{"antigravity":{"tier":true,"systemPrompt":{"append":true}}}}})
            }
            Some("session/new") => {
                mcp = params["mcpServers"].as_array().unwrap().first().cloned();
                system = params["_meta"]["antigravity"]["systemPrompt"]["append"].clone();
                json!({"sessionId":if system.is_string() {"active"} else {"capacity"},"_meta":{"antigravity":{"tier":{"id":"g1-pro-tier","name":"Google AI Pro"}}}})
            }
            Some("session/set_config_option") => {
                let session = &params["sessionId"];
                let selected = if params["configId"] == "thought_level" {
                    params["value"].as_str().unwrap()
                } else {
                    "high"
                };
                let options = [("model", "gemini-4-neon"), ("thought_level", selected)].map(|(id, value)| json!({"id":id,"name":id,"type":"select","currentValue":value,"options":[{"value":value,"name":value}]}));
                write_json(
                    &mut out,
                    json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"config_option_update","configOptions":options}}}),
                );
                write_json(
                    &mut out,
                    json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"usage_update","used":0,"size":100000}}}),
                );
                json!({"configOptions":options})
            }
            Some("session/prompt") => {
                assert_eq!(params["sessionId"], "active");
                let text = params["prompt"][0]["text"].as_str().unwrap();
                if text.contains("Stop and replace the previous directive") {
                    if let Some(path) = marker
                        .as_ref()
                        .and_then(|path: &std::path::PathBuf| path.parent())
                    {
                        fs::write(path.join("steered"), text).unwrap();
                    }
                    write_json(
                        &mut out,
                        json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"active","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Steered reply complete"}}}}),
                    );
                    write_json(
                        &mut out,
                        json!({"jsonrpc":"2.0","id":request["id"],"result":{"stopReason":"end_turn"}}),
                    );
                    continue;
                }
                if let Some(directory) = text
                    .rsplit_once("Follow-up at ")
                    .map(|(_, directory)| directory)
                {
                    fs::write(
                        Path::new(directory).join("followup"),
                        json!({"prompt":text,"system":system}).to_string(),
                    )
                    .unwrap();
                    write_json(
                        &mut out,
                        json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"active","update":{"sessionUpdate":"usage_update","used":99,"size":100000}}}),
                    );
                    write_json(
                        &mut out,
                        json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"active","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Follow-up complete"}}}}),
                    );
                    write_json(
                        &mut out,
                        json!({"jsonrpc":"2.0","id":request["id"],"result":{"stopReason":"end_turn"}}),
                    );
                    continue;
                }
                let (identity, directory) = text.split_once(" fixture at ").unwrap();
                marker = Some(Path::new(directory).join(identity));
                write_json(
                    &mut out,
                    json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"active","update":{"sessionUpdate":"usage_update","used":41,"size":100000}}}),
                );
                write_json(
                    &mut out,
                    json!({"jsonrpc":"2.0","id":80,"method":"session/request_permission","params":{"sessionId":"active","toolCall":{"toolCallId":"fixture-call","name":"mcp_ycoding_fixture_wait","args":{},"rawInput":{}},"options":[{"optionId":"continue","name":"Allow once","kind":"allow_once"}]}}),
                );
                pending = Some(request["id"].clone());
                continue;
            }
            Some("session/cancel") => {
                assert_eq!(params["sessionId"], "active");
                write_json(
                    &mut out,
                    json!({"jsonrpc":"2.0","id":pending.take().unwrap(),"result":{"stopReason":"cancelled"}}),
                );
                completed = Some("cancel acknowledged and session closed\n");
                continue;
            }
            Some("session/close") => {
                if params["sessionId"] == "active"
                    && let Some(completed) = completed.take()
                {
                    fs::write(marker.as_ref().unwrap(), completed).unwrap();
                }
                json!({})
            }
            None if request["id"] == 80 => {
                assert_eq!(
                    request["result"]["outcome"],
                    json!({"outcome":"selected","optionId":"continue"})
                );
                let env = mcp.as_ref().unwrap()["env"].as_array().unwrap();
                let value = |key| {
                    env.iter().find(|item| item["name"] == key).unwrap()["value"]
                        .as_str()
                        .unwrap()
                };
                let mut socket = UnixStream::connect(value("YCODING_PROVIDER_MCP_SOCKET")).unwrap();
                socket
                    .write_all(value("YCODING_PROVIDER_MCP_CAPABILITY").as_bytes())
                    .unwrap();
                let mut input = BufReader::new(socket.try_clone().unwrap());
                write_json(
                    &mut socket,
                    json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}}}),
                );
                let mut line = String::new();
                input.read_line(&mut line).unwrap();
                write_json(
                    &mut socket,
                    json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                );
                write_json(
                    &mut socket,
                    json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"fixture_wait","arguments":{}}}),
                );
                if marker.as_ref().unwrap().file_name().unwrap() == "sibling" {
                    let mut output = out.try_clone().unwrap();
                    let path = marker.clone().unwrap();
                    let id = pending.clone().unwrap();
                    std::thread::spawn(move || {
                        line.clear();
                        if input.read_line(&mut line).unwrap() == 0 {
                            return;
                        }
                        let response: Value = serde_json::from_str(&line).unwrap();
                        assert_eq!(response["id"], 2);
                        if response.get("result").is_none() || response["result"]["isError"] == true
                        {
                            return;
                        }
                        fs::write(path, "tool result received\n").unwrap();
                        write_json(
                            &mut output,
                            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"active","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"sibling finished"}}}}),
                        );
                        write_json(
                            &mut output,
                            json!({"jsonrpc":"2.0","id":id,"result":{"stopReason":"end_turn","usage":{"inputTokens":160,"cachedReadTokens":40,"cachedWriteTokens":0,"outputTokens":16,"thoughtTokens":6,"totalTokens":222}}}),
                        );
                    });
                }
                connection = Some(socket);
                continue;
            }
            _ => panic!("unexpected fixture method"),
        };
        write_json(
            &mut out,
            json!({"jsonrpc":"2.0","id":request["id"],"result":result}),
        );
    }
    drop(connection);
}

fn fixture_number(name: &str) -> Option<u64> {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
}

fn write_json(output: &mut impl Write, value: Value) {
    writeln!(output, "{value}").unwrap();
    output.flush().unwrap();
}
