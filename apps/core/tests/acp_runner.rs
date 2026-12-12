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
    DomainDecode, JsonObject, model::Ref, parse_json, permission, project_id::ProjectId, session,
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

#[test]
fn sandboxed_antigravity_launch_asks_sandbox_escalation() {
    compio::runtime::Runtime::new().unwrap().block_on(async {
        let fixture = filesystem_fixture::Fixture::new();
        let executable = fixture.write(
            "agent",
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
        row.agent = Some("build".into());
        store
            .submit(move |tx| {
                ycoding_store::session::SessionTable::put(tx, &row)?;
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        let rules = permission::Ruleset::decode(
            &parse_json(
                r#"[{"action":"*","resource":"*","effect":"allow"},{"action":"sandbox_escalation","resource":"*","effect":"ask"}]"#,
            )
            .unwrap(),
        )
        .unwrap();
        let authority = Authority {
            store: store.client(),
            agents: Arc::new(move |_| Some(("build".into(), rules.clone()))),
        };
        let (requests, asked) = async_channel::unbounded();
        let publish: ycoding_core::tools::policy::Publisher = Arc::new(move |event| {
            if event.type_ == "permission.asked" {
                requests.try_send(()).map_err(|error| error.to_string())?;
            }
            Ok(())
        });
        let permissions =
            Permissions::new(authority.clone(), ProjectId::new("prj_one").unwrap(), publish.clone());
        let guardrails = Guardrails::new(
            authority,
            Settings {
                workdir: directory.into(),
                custom: Arc::new(Vec::new),
                enabled: false,
                limits: Limits::default(),
            },
            publish,
        );
        let tools = Arc::new(Registry::new(
            Arc::new(tool_output_store::Store::new(
                &ycoding_core::resources::config::Roots::development(&fixture.0).unwrap(),
            )),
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
            agents: DomainState::new(agent::Service::new(vec![agent::empty("build".into())])),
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
        let host = AntigravityHost::new(
            CatalogSource::new(Some(executable.clone()), Some(fixture.0.clone())),
            Some(executable.clone()),
            LeafPolicy {
                permissions: permissions.clone(),
                guardrails,
            },
            autonomy,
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
        let review = async |reply: &str| {
            ycoding_core::exec::timeout(Duration::from_secs(10), asked.recv())
                .await
                .unwrap()
                .unwrap();
            let pending = permissions.list();
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].action.as_str(), Some("sandbox_escalation"));
            assert_eq!(
                pending[0].resources,
                vec![executable.display().to_string().into()]
            );
            permissions
                .reply(&pending[0].id, permission::Reply(reply.into()), None)
                .unwrap();
        };

        checkpoint::admit(&service, "ses_sandboxed_ag", "msg_ag_1", "hello", 4).await;
        let run = ycoding_core::exec::spawn({
            let coordinator = coordinator.clone();
            let id = id.clone();
            async move { coordinator.run(&id).await }
        });
        review("reject").await;
        let error = run.await.unwrap().unwrap_err().to_string();
        assert!(
            error.contains(
                "Running the Antigravity CLI outside the sandbox was not approved. Approve the sandbox escalation or switch this Session to Full Access in /autonomous."
            ),
            "expected the rejected escalation while Sandboxed, got: {error}"
        );
        assert!(!fixture.0.join("followup").exists());
        assert!(!fixture.0.join("all-launches").exists());

        checkpoint::admit(
            &service,
            "ses_sandboxed_ag",
            "msg_ag_2",
            &format!("Follow-up at {directory}"),
            5,
        )
        .await;
        let run = ycoding_core::exec::spawn({
            let coordinator = coordinator.clone();
            let id = id.clone();
            async move { coordinator.run(&id).await }
        });
        review("once").await;
        run.await.unwrap().unwrap();
        assert!(
            asked.try_recv().is_err(),
            "same executable must not ask sandbox_escalation twice in one turn"
        );
        assert!(fixture.0.join("followup").exists());
        coordinator.shutdown().await.unwrap();
    });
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
                for update in [
                    json!({"sessionUpdate":"config_option_update","configOptions":options}),
                    json!({"sessionUpdate":"usage_update","used":0,"size":100000}),
                ] {
                    write_json(
                        &mut out,
                        json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":params["sessionId"],"update":update}}),
                    );
                }
                json!({"configOptions":options})
            }
            Some("session/prompt") => {
                let mut file = File::options()
                    .create(true)
                    .append(true)
                    .open(&record)
                    .unwrap();
                writeln!(file, "{}", params["prompt"]).unwrap();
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
                    "low"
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

fn write_json(output: &mut impl Write, value: Value) {
    writeln!(output, "{value}").unwrap();
    output.flush().unwrap();
}
