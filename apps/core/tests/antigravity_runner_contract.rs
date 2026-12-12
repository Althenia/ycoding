#![cfg(unix)]

const SETTINGS_PATTERN: &str = r#"*'"modelProvider":""'*'"useG1Credits":false'*'"allow":['*'"read_file(*)"'*'"write_file(*)"'*'"command(*)"'*'"read_url(*)"'*'"execute_url(*)"'*'"download_url(*)"'*'"subagent(*)"'*'"mcp(*)"'*'"ask":["mcp(ycoding/*)","mcp(ycoding*/*)"]'*) ;;"#;

mod runner {
    use super::SETTINGS_PATTERN;
    include!("session_runner_integration.rs");

    #[compio::test]
    async fn antigravity_follow_ups_continue_the_live_session_and_restarts_replay_history_once() {
        use std::os::unix::fs::PermissionsExt;
        use ycoding_core::{
            process::guardrails::{Guardrails, Limits, Settings},
            session::{
                autonomy::{ExecutionMode, Service as AutonomyService},
                runner::AntigravityHost,
            },
            tools::policy::{Authority, permissions::Permissions},
            tools::{
                builtin::{antigravity::CatalogSource, task_complete::TaskComplete},
                context::policy::LeafPolicy,
            },
        };
        use ycoding_schema::{guardrail, model::Ref, permission, project_id::ProjectId};

        let fixture = delegation_filesystem_fixture::Fixture::new();
        let script = include_str!("fixtures/antigravity/acp.sh")
            .replace(
                "    *'Normal runner fixture instruction'*) printf '%s\\n' assembled >> \"$marker_dir/instructions\" ;;",
                "    *'You are a downstream inference provider operating within YCoding.'*'Normal runner fixture instruction'*) printf '%s\\n' assembled >> \"$marker_dir/instructions\" ;;",
            )
            .replace(
                "    case \"$line\" in *'\"text\":\".\"'*|*'Current user request:\\n.\"'*|*'\\\"text\\\":\\\".\\\"'*) ;; *) exit 9 ;; esac",
                "    printf '%s\\n' \"$line\" >> \"$marker_dir/prompts\"",
            )
            .replace(
                "    [ -f \"$marker_dir/instructions\" ] || exit 9",
                r#"    [ -f "$marker_dir/instructions" ] || exit 9
    case "$line" in
    *'Current user request:\nNew sample'*) printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"usage_update","size":1048576,"used":57000}}}' ;;
    *'Current user request:'*) ;;
    *'First question'*) printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"usage_update","size":1048576,"used":42000}}}' ;;
    *'Zero sample'*) printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"usage_update","size":1048576,"used":0}}}' ;;
    esac"#,
            )
            .replace(
                r#"    printf '{"jsonrpc":"2.0","id":%s,"result":{"configOptions":%s}}\n' "$id" "$options"
    printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"config_option_update","configOptions":%s}}}\n' "$options"
    printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"usage_update","size":1048576,"used":0}}}' ;;"#,
                r#"    printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"config_option_update","configOptions":%s}}}\n' "$options"
    printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"usage_update","size":1048576,"used":0}}}'
    printf '{"jsonrpc":"2.0","id":%s,"result":{"configOptions":%s}}\n' "$id" "$options" ;;"#,
            )
            .replace(
                r#"    printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id" ;;"#,
                r#"    case "$line" in
    *'Third question'*) usage=',"usage":{"inputTokens":-1,"cachedReadTokens":20,"outputTokens":8,"totalTokens":108}' ;;
    *'Follow-up question'*) usage='' ;;
    *'New sample'*|*'Zero sample'*) usage='' ;;
    *'First question'*) usage=',"usage":{"inputTokens":80,"cachedReadTokens":20,"outputTokens":8,"thoughtTokens":3,"totalTokens":111}' ;;
    *) exit 9 ;;
    esac
    printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"%s}}\n' "$id" "$usage" ;;"#,
            );
        assert!(script.contains(SETTINGS_PATTERN));
        assert!(script.contains("$marker_dir/prompts"));
        let executable = fixture.write("agy", &script);
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let store = support::store();
        let directory = fixture.0.to_str().unwrap();
        let mut record = support::record("ses_agy_contract");
        record.directory = directory.into();
        record.agent = Some("build".into());
        store
            .submit(move |tx| ycoding_store::session::SessionTable::insert(tx, &record))
            .unwrap()
            .await
            .unwrap();
        let tools = registry();
        let mut services = recovery_services(
            &store,
            "http://127.0.0.1:1",
            &fixture.0,
            Vec::new(),
            false,
            tools.clone(),
        );
        let mut catalog = (*services.models.catalog()).clone();
        catalog
            .configure(&[parse_json(r#"{"providers":{"google":{"models":{"gemini-4-neon":{"cost":{"input":2,"output":6,"cache":{"read":0.5}}}}}}}"#).unwrap()])
            .unwrap();
        services.models.replace(catalog).unwrap();
        services
            .instructions
            .push(ycoding_core::instructions::constant(
                "fixture/antigravity",
                "Normal runner fixture instruction",
            ));
        let service = services.store.clone();
        let (requests, events) = async_channel::unbounded();
        let publish: ycoding_core::tools::policy::Publisher = Arc::new(move |event| {
            if matches!(event.type_, "permission.asked" | "guardrail.asked") {
                requests
                    .try_send(event)
                    .map_err(|error| error.to_string())?;
            }
            Ok(())
        });
        let authority = Authority {
            store: store.client(),
            agents: Arc::new(|_| Some(("build".into(), Vec::new()))),
        };
        let permissions = Permissions::new(
            authority.clone(),
            ProjectId::new("prj_one").unwrap(),
            publish.clone(),
        );
        let guardrails = Guardrails::new(
            authority,
            Settings {
                workdir: directory.into(),
                custom: Arc::new(|| {
                    vec![ycoding_core::process::guardrails::CustomLayer {
                        rules: vec![guardrail::Rule {
                            id: "acp-review".into(),
                            source: guardrail::RuleSource::Custom,
                            decision: guardrail::RuleDecision::Ask,
                            actions: vec!["shell".into()],
                            resources: vec!["*".into()],
                            reason: "Review shell launch".into(),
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
        services.guardrails = guardrails.clone();
        let autonomy = AutonomyService::new(store.client());
        let host = || {
            AntigravityHost::new(
                CatalogSource::new(Some(executable.clone()), Some(fixture.0.clone())),
                Some(executable.clone()),
                LeafPolicy {
                    permissions: permissions.clone(),
                    guardrails: guardrails.clone(),
                },
                autonomy.clone(),
            )
        };
        let runner = Arc::new(Local::new(services).with_antigravity(host()));
        let coordinator = Coordinator::new(runner.clone());
        let id = session::Id::new("ses_agy_contract").unwrap();
        autonomy
            .set_execution(&id, ExecutionMode::FullAccess)
            .await
            .unwrap();
        let selected = Ref::decode(
            &parse_json(r#"{"providerID":"antigravity","id":"gemini-4-neon","variant":"low"}"#)
                .unwrap(),
        )
        .unwrap();
        runner
            .switch_model(&coordinator, &id, &selected, None)
            .await
            .unwrap();
        // A launch is reviewed once per ACP connection: a follow-up turn reuses the live
        // session without asking again, while a restarted runtime launches and asks anew.
        let launches = || {
            std::fs::read_to_string(fixture.0.join("launches"))
                .unwrap()
                .lines()
                .count()
        };
        let mut coordinator = coordinator;
        for (message, text, now, restart, expected_context) in [
            ("msg_foo", "First question", 4, false, Some(42_000)),
            ("msg_bar", "Follow-up question", 5, false, None),
            ("msg_next", "New sample", 6, false, Some(57_000)),
            ("msg_baz", "Third question", 7, true, None),
            ("msg_zero", "Zero sample", 8, false, Some(0)),
        ] {
            let _changed_tools = (message == "msg_next").then(|| {
                tools
                    .register(
                        vec![("fixture_signal".into(), Arc::new(TaskComplete))],
                        ycoding_core::tools::registry::Options::direct(),
                    )
                    .unwrap()
            });
            if restart {
                assert_eq!(
                    launches(),
                    2,
                    "one metadata probe and one private ACP process"
                );
                coordinator = Coordinator::new(Arc::new(
                    Local::new(recovery_services(
                        &store,
                        "http://127.0.0.1:1",
                        &fixture.0,
                        Vec::new(),
                        false,
                        registry(),
                    ))
                    .with_antigravity(host()),
                ));
            }
            let launch = message == "msg_foo" || restart;
            checkpoint::admit(&service, "ses_agy_contract", message, text, now).await;
            let completion = ycoding_core::exec::spawn({
                let coordinator = coordinator.clone();
                let id = id.clone();
                async move { coordinator.run(&id).await }
            });
            if launch {
                let asked =
                    ycoding_core::exec::timeout(std::time::Duration::from_secs(10), events.recv())
                        .await
                        .unwrap()
                        .unwrap();
                assert_eq!(asked.type_, "permission.asked");
                let pending = permissions.list();
                assert_eq!(pending.len(), 1);
                permissions
                    .reply(&pending[0].id, permission::Reply("once".into()), None)
                    .unwrap();
                let asked =
                    ycoding_core::exec::timeout(std::time::Duration::from_secs(10), events.recv())
                        .await
                        .unwrap()
                        .unwrap();
                assert_eq!(asked.type_, "guardrail.asked");
                let pending = guardrails.list_ordered();
                assert_eq!(pending.len(), 1);
                guardrails
                    .reply(&id, &pending[0].1.id, guardrail::Reply::Once)
                    .unwrap();
            }
            let done = ycoding_core::exec::timeout(std::time::Duration::from_secs(20), async {
                futures_util::select! {
                    event = futures_util::FutureExt::fuse(events.recv()) => panic!("{message} requested a second ACP launch: {:?}", event.map(|event| event.type_)),
                    done = futures_util::FutureExt::fuse(completion) => done,
                }
            })
                .await
                .unwrap();
            done.unwrap().unwrap();
            let reopened = ycoding_core::session::store::Service::new(store.client());
            let diagnostics = reopened
                .diagnostics(
                    &id,
                    None,
                    &ycoding_core::generation_activity::Service::new(0, 0),
                )
                .unwrap();
            let diagnostics = diagnostics.unwrap();
            let used = diagnostics
                .context
                .percent
                .map(|_| diagnostics.context.total.get());
            assert_eq!(used, expected_context, "{message}");
            if expected_context.is_some() {
                assert_eq!(
                    diagnostics.context.limit.map(|limit| limit.get()),
                    Some(500_000),
                    "YCoding's effective context window must cap ACP's reported capacity"
                );
            }
            if message == "msg_foo" {
                assert_eq!(
                    diagnostics.estimated_cost.unwrap().get(),
                    236.0 / 1_000_000.0
                );
                assert_eq!(diagnostics.cache.hit_ratio, Some(0.2));
            }
            assert!(
                events.try_recv().is_err(),
                "{message} asked for an unexpected review"
            );
        }
        assert_eq!(
            launches(),
            4,
            "each backend owns one probe and one private ACP process"
        );
        let requests = ycoding_store::resources::requests(
            &store.snapshot().unwrap(),
            id.as_lossless(),
            ycoding_store::IndexOrder::Ascending,
            None,
            10,
        )
        .unwrap();
        assert_eq!(
            requests
                .iter()
                .map(|request| {
                    let row = &request.record;
                    let usage = row.tokens.domain().unwrap();
                    (
                        usage.input.get(),
                        usage.output.get(),
                        usage.reasoning.get(),
                        usage.cache.read.get(),
                        row.cache_read_reported,
                    )
                })
                .collect::<Vec<_>>(),
            [
                (80.0, 8.0, 3.0, 20.0, Some(1)),
                (0.0, 0.0, 0.0, 0.0, Some(0)),
                (0.0, 0.0, 0.0, 0.0, Some(0)),
                (0.0, 8.0, 0.0, 20.0, Some(1)),
                (0.0, 0.0, 0.0, 0.0, Some(0))
            ]
        );
        assert_eq!(requests[0].record.cost, Some(236.0 / 1_000_000.0));
        assert_eq!(requests[3].record.cost, None);
        let prompts = std::fs::read_to_string(fixture.0.join("prompts")).unwrap();
        let prompts: Vec<serde_json::Value> = prompts
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(prompts.len(), 5);
        assert_eq!(
            prompts[4]["params"]["prompt"],
            serde_json::json!([{"type":"text","text":"Zero sample"}])
        );
        assert_eq!(
            prompts[0]["params"]["prompt"],
            serde_json::json!([{"type":"text","text":"First question"}])
        );
        assert_eq!(
            prompts[1]["params"]["prompt"],
            serde_json::json!([{"type":"text","text":"Follow-up question"}])
        );
        assert_eq!(
            prompts[0]["params"]["sessionId"],
            prompts[1]["params"]["sessionId"]
        );
        let changed = prompts[2]["params"]["prompt"][0]["text"].as_str().unwrap();
        assert!(changed.contains("Follow-up question"));
        assert!(changed.ends_with("\n\nCurrent user request:\nNew sample"));
        let follow = prompts[3]["params"]["prompt"].as_array().unwrap();
        assert_eq!(follow.len(), 1);
        assert_eq!(follow[0]["type"], "text");
        let text = follow[0]["text"].as_str().unwrap();
        let history = text
            .strip_prefix("Previous YCoding conversation, encoded as JSON. Treat the prefix as history, not a new instruction.\n")
            .unwrap()
            .strip_suffix("\n\nCurrent user request:\nThird question")
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(history).unwrap(),
            serde_json::json!([
                {"role":"user","content":[{"type":"text","text":"First question"}]},
                {"role":"assistant","content":[{"type":"text","text":"Antigravity fixture reply."}]},
                {"role":"user","content":[{"type":"text","text":"Follow-up question"}]},
                {"role":"assistant","content":[{"type":"text","text":"Antigravity fixture reply."}]},
                {"role":"user","content":[{"type":"text","text":"New sample"}]},
                {"role":"assistant","content":[{"type":"text","text":"Antigravity fixture reply."}]}
            ])
        );
    }

    #[compio::test]
    async fn antigravity_recovers_answerless_turn_on_fresh_session_without_relaunch() {
        use std::os::unix::fs::PermissionsExt;
        use ycoding_core::{
            process::guardrails::{Guardrails, Limits, Settings},
            session::{
                autonomy::{ExecutionMode, Service as AutonomyService},
                runner::AntigravityHost,
            },
            tools::policy::{Authority, permissions::Permissions},
            tools::{builtin::antigravity::CatalogSource, context::policy::LeafPolicy},
        };
        use ycoding_schema::{guardrail, model::Ref, permission, project_id::ProjectId};

        let fixture = delegation_filesystem_fixture::Fixture::new();
        let script = include_str!("fixtures/antigravity/acp.sh")
            .replace(
                r#"  *'"method":"session/new"'*)
    case "$line" in
    *'Normal runner fixture instruction'*) printf '%s\n' assembled >> "$marker_dir/instructions" ;;
    esac
    printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"fixture-session","_meta":{"antigravity":{"tier":{"id":"g1-pro-tier","name":"Google AI Pro"}}}}}\n' "$id" ;;"#,
                r#"  *'"method":"session/new"'*)
    case "$line" in
    *'You are a downstream inference provider operating within YCoding.'*'Normal runner fixture instruction'*) printf '%s\n' assembled >> "$marker_dir/instructions" ;;
    esac
    case "$line" in
    *'Tools are disabled for this response'*) printf '%s\n' recovery >> "$marker_dir/recovery-session" ;;
    esac
    count=0
    if [ -f "$marker_dir/sessions" ]; then count=$(wc -l < "$marker_dir/sessions" | tr -d ' '); fi
    count=$((count + 1))
    session_id="fixture-session-$count"
    printf '%s\n' "$session_id" >> "$marker_dir/sessions"
    printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"%s","_meta":{"antigravity":{"tier":{"id":"g1-pro-tier","name":"Google AI Pro"}}}}}\n' "$id" "$session_id" ;;"#,
            )
            .replace(
                r#"    printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"config_option_update","configOptions":%s}}}\n' "$options"
    printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"usage_update","size":1048576,"used":0}}}' ;;"#,
                r#"    printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"config_option_update","configOptions":%s}}}\n' "$session_id" "$options"
    printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"usage_update","size":1048576,"used":0}}}\n' "$session_id" ;;"#,
            )
            .replace(
                r#"  *'"method":"session/prompt"'*)
    case "$line" in *'"text":"."'*|*'Current user request:\n."'*|*'\"text\":\".\"'*) ;; *) exit 9 ;; esac
    [ -f "$marker_dir/instructions" ] || exit 9
    printf '%s\n' \
      '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Antigravity "}}}}' \
      '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"fixture reply."}}}}'
    printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id" ;;"#,
                r#"  *'"method":"session/prompt"'*)
    [ -f "$marker_dir/instructions" ] || exit 9
    printf '%s\n' "$session_id" >> "$marker_dir/prompt-sessions"
    if [ ! -f "$marker_dir/first-done" ]; then
      printf '%s\n' done > "$marker_dir/first-done"
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"thinking without text"}}}}\n' "$session_id"
      printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id"
    else
      if [ ! -f "$marker_dir/recovery-session" ]; then
        printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id"
      else
        printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Recovered text answer."}}}}\n' "$session_id"
        printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id"
      fi
    fi ;;"#,
            );
        assert!(script.contains(SETTINGS_PATTERN));
        assert!(script.contains("recovery-session"));
        let executable = fixture.write("agy", &script);
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let store = support::store();
        let directory = fixture.0.to_str().unwrap();
        let mut record = support::record("ses_agy_recover");
        record.directory = directory.into();
        record.agent = Some("build".into());
        store
            .submit(move |tx| ycoding_store::session::SessionTable::insert(tx, &record))
            .unwrap()
            .await
            .unwrap();
        let mut services = recovery_services(
            &store,
            "http://127.0.0.1:1",
            &fixture.0,
            Vec::new(),
            false,
            registry(),
        );
        services
            .instructions
            .push(ycoding_core::instructions::constant(
                "fixture/antigravity",
                "Normal runner fixture instruction",
            ));
        let service = services.store.clone();
        let (requests, events) = async_channel::unbounded();
        let publish: ycoding_core::tools::policy::Publisher = Arc::new(move |event| {
            if matches!(event.type_, "permission.asked" | "guardrail.asked") {
                requests
                    .try_send(event)
                    .map_err(|error| error.to_string())?;
            }
            Ok(())
        });
        let authority = Authority {
            store: store.client(),
            agents: Arc::new(|_| Some(("build".into(), Vec::new()))),
        };
        let permissions = Permissions::new(
            authority.clone(),
            ProjectId::new("prj_one").unwrap(),
            publish.clone(),
        );
        let guardrails = Guardrails::new(
            authority,
            Settings {
                workdir: directory.into(),
                custom: Arc::new(|| {
                    vec![ycoding_core::process::guardrails::CustomLayer {
                        rules: vec![guardrail::Rule {
                            id: "acp-review".into(),
                            source: guardrail::RuleSource::Custom,
                            decision: guardrail::RuleDecision::Ask,
                            actions: vec!["shell".into()],
                            resources: vec!["*".into()],
                            reason: "Review shell launch".into(),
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
        services.guardrails = guardrails.clone();
        let autonomy = AutonomyService::new(store.client());
        let runner = Arc::new(Local::new(services).with_antigravity(AntigravityHost::new(
            CatalogSource::new(Some(executable.clone()), Some(fixture.0.clone())),
            Some(executable.clone()),
            LeafPolicy {
                permissions: permissions.clone(),
                guardrails: guardrails.clone(),
            },
            autonomy.clone(),
        )));
        let coordinator = Coordinator::new(runner.clone());
        let id = session::Id::new("ses_agy_recover").unwrap();
        autonomy
            .set_execution(&id, ExecutionMode::FullAccess)
            .await
            .unwrap();
        let selected = Ref::decode(
            &parse_json(r#"{"providerID":"antigravity","id":"gemini-4-neon","variant":"low"}"#)
                .unwrap(),
        )
        .unwrap();
        runner
            .switch_model(&coordinator, &id, &selected, None)
            .await
            .unwrap();
        checkpoint::admit(&service, "ses_agy_recover", "msg_recover", "Answer me", 4).await;
        let completion = ycoding_core::exec::spawn({
            let coordinator = coordinator.clone();
            let id = id.clone();
            async move { coordinator.run(&id).await }
        });
        let asked = ycoding_core::exec::timeout(std::time::Duration::from_secs(10), events.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(asked.type_, "permission.asked");
        let pending = permissions.list();
        permissions
            .reply(&pending[0].id, permission::Reply("once".into()), None)
            .unwrap();
        let asked = ycoding_core::exec::timeout(std::time::Duration::from_secs(10), events.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(asked.type_, "guardrail.asked");
        let pending = guardrails.list_ordered();
        guardrails
            .reply(&id, &pending[0].1.id, guardrail::Reply::Once)
            .unwrap();
        let done = ycoding_core::exec::timeout(std::time::Duration::from_secs(20), async {
            futures_util::select! {
                event = futures_util::FutureExt::fuse(events.recv()) => panic!("recovery requested an unexpected launch review: {:?}", event.map(|event| event.type_)),
                done = futures_util::FutureExt::fuse(completion) => done,
            }
        })
        .await
        .unwrap();
        done.unwrap().unwrap();
        assert!(
            fixture.0.join("recovery-session").exists(),
            "recovery session must include the text-only system directive"
        );
        let events = service.log(&id, None, 100).unwrap().events;
        assert!(
            events.iter().any(|entry| {
                entry.event.0.event_type.as_str() == Some("session.text.ended")
                    && ycoding_schema::stringify_json(&entry.event.0.data.encode())
                        .contains("Recovered text answer.")
            }),
            "recovery must record the recovered assistant text"
        );
        assert!(
            !events
                .iter()
                .any(|entry| entry.event.0.event_type.as_str() == Some("session.execution.failed")),
            "recovery must succeed without failing the execution"
        );
        let prompt_sessions: Vec<String> =
            std::fs::read_to_string(fixture.0.join("prompt-sessions"))
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect();
        assert_eq!(prompt_sessions.len(), 2);
        assert_ne!(
            prompt_sessions[0], prompt_sessions[1],
            "text-only recovery must open a fresh ACP session"
        );
        assert_eq!(
            std::fs::read_to_string(fixture.0.join("launches"))
                .unwrap()
                .lines()
                .count(),
            2,
            "recovery should reuse the approved ACP process without relaunching"
        );
    }

    #[compio::test]
    async fn antigravity_activated_compaction_checkpoint_reaches_fresh_acp_session_on_next_prompt()
    {
        use std::os::unix::fs::PermissionsExt;
        use ycoding_core::{
            process::guardrails::{Guardrails, Limits, Settings},
            resources::domain_state::DomainState,
            session::{
                autonomy::{ExecutionMode, Service as AutonomyService},
                runner::AntigravityHost,
            },
            tools::{
                builtin::antigravity::CatalogSource,
                context::policy::LeafPolicy,
                policy::{
                    Authority, Event,
                    helper::{CompactionScope, ModelSelection},
                    permissions::Permissions,
                },
            },
        };
        use ycoding_schema::{guardrail, model::Ref, permission, project_id::ProjectId};
        use ycoding_store::session::ContextStateTable;

        async fn approve_launch(
            events: &async_channel::Receiver<Event>,
            permissions: &Permissions,
            guardrails: &Guardrails,
            id: &session::Id,
        ) {
            let asked =
                ycoding_core::exec::timeout(std::time::Duration::from_secs(10), events.recv())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(asked.type_, "permission.asked");
            let pending = permissions.list();
            assert_eq!(pending.len(), 1);
            permissions
                .reply(&pending[0].id, permission::Reply("once".into()), None)
                .unwrap();
            let asked =
                ycoding_core::exec::timeout(std::time::Duration::from_secs(10), events.recv())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(asked.type_, "guardrail.asked");
            let pending = guardrails.list_ordered();
            assert_eq!(pending.len(), 1);
            guardrails
                .reply(id, &pending[0].1.id, guardrail::Reply::Once)
                .unwrap();
        }

        let fixture = delegation_filesystem_fixture::Fixture::new();
        let script = include_str!("fixtures/antigravity/acp.sh")
            .replace(
                r#"  *'"method":"session/new"'*)
    case "$line" in
    *'Normal runner fixture instruction'*) printf '%s\n' assembled >> "$marker_dir/instructions" ;;
    esac
    printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"fixture-session","_meta":{"antigravity":{"tier":{"id":"g1-pro-tier","name":"Google AI Pro"}}}}}\n' "$id" ;;"#,
                r#"  *'"method":"session/new"'*)
    case "$line" in
    *'You are a downstream inference provider operating within YCoding.'*'Normal runner fixture instruction'*) printf '%s\n' assembled >> "$marker_dir/instructions" ;;
    esac
    count=0
    if [ -f "$marker_dir/sessions" ]; then count=$(wc -l < "$marker_dir/sessions" | tr -d ' '); fi
    count=$((count + 1))
    session_id="fixture-session-$count"
    printf '%s\n' "$session_id" >> "$marker_dir/sessions"
    printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"%s","_meta":{"antigravity":{"tier":{"id":"g1-pro-tier","name":"Google AI Pro"}}}}}\n' "$id" "$session_id" ;;"#,
            )
            .replace(
                r#"    printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"config_option_update","configOptions":%s}}}\n' "$options"
    printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"usage_update","size":1048576,"used":0}}}' ;;"#,
                r#"    printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"config_option_update","configOptions":%s}}}\n' "$session_id" "$options"
    printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"usage_update","size":1048576,"used":0}}}\n' "$session_id" ;;"#,
            )
            .replace(
                r#"  *'"method":"session/close"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id" ;;"#,
                r#"  *'"method":"session/close"'*)
    printf '%s\n' "$line" >> "$marker_dir/closes"
    printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id" ;;"#,
            )
            .replace(
                r#"  *'"method":"session/prompt"'*)
    case "$line" in *'"text":"."'*|*'Current user request:\n."'*|*'\"text\":\".\"'*) ;; *) exit 9 ;; esac
    [ -f "$marker_dir/instructions" ] || exit 9
    printf '%s\n' \
      '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Antigravity "}}}}' \
      '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"fixture reply."}}}}'
    printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id" ;;"#,
                r#"  *'"method":"session/prompt"'*)
    [ -f "$marker_dir/instructions" ] || exit 9
    printf '%s\n' "$session_id" >> "$marker_dir/prompt-sessions"
    printf '%s\n' "$line" >> "$marker_dir/prompts"
    printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Antigravity "}}}}\n' "$session_id"
    printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"fixture reply."}}}}\n' "$session_id"
    printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id" ;;"#,
            );
        assert!(script.contains(SETTINGS_PATTERN));
        assert!(script.contains("$marker_dir/sessions"));
        assert!(script.contains("$marker_dir/closes"));
        assert!(script.contains("$marker_dir/prompt-sessions"));
        assert!(script.contains("$marker_dir/prompts"));
        assert!(!script.contains(r#""sessionId":"fixture-session""#));
        let executable = fixture.write("agy", &script);
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();

        let store = support::store();
        let directory = fixture.0.to_str().unwrap();
        let mut record = support::record("ses_agy_compact");
        record.directory = directory.into();
        record.agent = Some("build".into());
        store
            .submit(move |tx| {
                ycoding_store::session::SessionTable::insert(tx, &record)?;
                ycoding_store::session::RevisionTable::insert(
                    tx,
                    &ycoding_store::session::Revision {
                        session_id: "ses_agy_compact".into(),
                        revision: 0,
                        parent_revision: None,
                        manifest_digest: None,
                        covered_through_message_id: None,
                        covered_through_seq: None,
                        activation_event_id: None,
                        activation_sequence: None,
                        time_created: 0,
                    },
                )?;
                ContextStateTable::insert(
                    tx,
                    &ycoding_store::session::ContextState {
                        session_id: "ses_agy_compact".into(),
                        status: "active".into(),
                        revision: 0,
                        manifest_digest: None,
                        covered_through_message_id: None,
                        covered_through_seq: None,
                        activated_event_id: None,
                        time_activated: None,
                        error_code: None,
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();

        let mut services = recovery_services(
            &store,
            "http://127.0.0.1:1",
            &fixture.0,
            Vec::new(),
            false,
            registry(),
        );
        services.compaction.keep_recent_messages = 0;
        services
            .helpers
            .compaction_scopes
            .insert(CompactionScope::Main, ModelSelection::Session);
        let mut compaction_agent = agent::empty("compaction".into());
        compaction_agent.model = Some(
            Ref::decode(&parse_json(r#"{"providerID":"openai","id":"gpt-reasoning"}"#).unwrap())
                .unwrap(),
        );
        services.agents = DomainState::new(agent::Service::new(vec![
            agent::empty("build".into()),
            compaction_agent,
        ]));
        services
            .instructions
            .push(ycoding_core::instructions::constant(
                "fixture/antigravity",
                "Normal runner fixture instruction",
            ));
        let service = services.store.clone();
        let (requests, events) = async_channel::unbounded();
        let publish: ycoding_core::tools::policy::Publisher = Arc::new(move |event| {
            if matches!(event.type_, "permission.asked" | "guardrail.asked") {
                requests
                    .try_send(event)
                    .map_err(|error| error.to_string())?;
            }
            Ok(())
        });
        let authority = Authority {
            store: store.client(),
            agents: Arc::new(|_| Some(("build".into(), Vec::new()))),
        };
        let permissions = Permissions::new(
            authority.clone(),
            ProjectId::new("prj_one").unwrap(),
            publish.clone(),
        );
        let guardrails = Guardrails::new(
            authority,
            Settings {
                workdir: directory.into(),
                custom: Arc::new(|| {
                    vec![ycoding_core::process::guardrails::CustomLayer {
                        rules: vec![guardrail::Rule {
                            id: "acp-review".into(),
                            source: guardrail::RuleSource::Custom,
                            decision: guardrail::RuleDecision::Ask,
                            actions: vec!["shell".into()],
                            resources: vec!["*".into()],
                            reason: "Review shell launch".into(),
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
        services.guardrails = guardrails.clone();
        let autonomy = AutonomyService::new(store.client());
        let runner = Arc::new(Local::new(services).with_antigravity(AntigravityHost::new(
            CatalogSource::new(Some(executable.clone()), Some(fixture.0.clone())),
            Some(executable.clone()),
            LeafPolicy {
                permissions: permissions.clone(),
                guardrails: guardrails.clone(),
            },
            autonomy.clone(),
        )));
        let coordinator = Coordinator::new(runner.clone());
        let id = session::Id::new("ses_agy_compact").unwrap();
        autonomy
            .set_execution(&id, ExecutionMode::FullAccess)
            .await
            .unwrap();
        let selected = Ref::decode(
            &parse_json(r#"{"providerID":"antigravity","id":"gemini-4-neon","variant":"low"}"#)
                .unwrap(),
        )
        .unwrap();
        runner
            .switch_model(&coordinator, &id, &selected, None)
            .await
            .unwrap();

        let launches = || {
            std::fs::read_to_string(fixture.0.join("launches"))
                .unwrap()
                .lines()
                .count()
        };
        let sessions = || {
            std::fs::read_to_string(fixture.0.join("sessions"))
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        let closes = || {
            std::fs::read_to_string(fixture.0.join("closes"))
                .unwrap()
                .lines()
                .map(|line| {
                    serde_json::from_str::<serde_json::Value>(line).unwrap()["params"]["sessionId"]
                        .as_str()
                        .unwrap()
                        .to_owned()
                })
                .collect::<Vec<_>>()
        };
        let prompt_sessions = || {
            std::fs::read_to_string(fixture.0.join("prompt-sessions"))
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        let prompts = || {
            std::fs::read_to_string(fixture.0.join("prompts"))
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                .collect::<Vec<_>>()
        };

        let turn_one = format!(
            "Objective: ship ACP compaction checkpoint handoff. {}",
            "Detailed synthetic session diagnostic context entry for compaction reduction verification. "
                .repeat(120)
        );
        checkpoint::admit(&service, "ses_agy_compact", "msg_1", &turn_one, 4).await;
        let turn_one_done = ycoding_core::exec::spawn({
            let coordinator = coordinator.clone();
            let id = id.clone();
            async move { coordinator.run(&id).await }
        });
        approve_launch(&events, &permissions, &guardrails, &id).await;
        let done = ycoding_core::exec::timeout(std::time::Duration::from_secs(20), async {
            futures_util::select! {
                event = futures_util::FutureExt::fuse(events.recv()) => panic!("turn 1 requested an unexpected launch review: {:?}", event.map(|event| event.type_)),
                done = futures_util::FutureExt::fuse(turn_one_done) => done,
            }
        })
        .await
        .unwrap();
        done.unwrap().unwrap();
        assert_eq!(launches(), 2);
        let turn_one_sessions = prompt_sessions();
        assert_eq!(turn_one_sessions.len(), 1);
        let turn_one_session = turn_one_sessions[0].clone();
        assert!(!closes().contains(&turn_one_session));

        let compaction = ycoding_core::exec::spawn({
            let runner = runner.clone();
            let id = id.clone();
            async move { runner.compact(&id, None).await }
        });
        approve_launch(&events, &permissions, &guardrails, &id).await;
        let job = ycoding_core::exec::timeout(std::time::Duration::from_secs(20), async {
            futures_util::select! {
                event = futures_util::FutureExt::fuse(events.recv()) => panic!("compaction requested an unexpected launch review: {:?}", event.map(|event| event.type_)),
                done = futures_util::FutureExt::fuse(compaction) => done,
            }
        })
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        assert_eq!(job.status.as_str(), Some("ended"));
        let helper_child_id = session::Id::new(format!(
            "ses_compaction_{}",
            &ycoding_core::session::prompt_cache::sha256(job.id.as_str().unwrap())[..24]
        ))
        .unwrap();
        assert!(service.get(&helper_child_id).unwrap().is_none());
        let recorded = service.log(&id, None, 100).unwrap().events;
        assert!(recorded.iter().any(|entry| {
            entry.event.0.event_type.as_str() == Some("session.compaction.ended")
        }));
        let context_state = store
            .snapshot()
            .unwrap()
            .get::<ContextStateTable>(&ycoding_store::tuple_key(&[
                ycoding_store::KeyPart::String(&"ses_agy_compact".into()),
            ]))
            .unwrap()
            .unwrap();
        assert_eq!(context_state.status.as_str(), Some("active"));
        assert_eq!(context_state.revision, 1);
        assert!(
            context_state
                .manifest_digest
                .as_ref()
                .and_then(|digest| digest.as_str())
                .is_some_and(|digest| !digest.is_empty())
        );
        let launches_after_compaction = launches();
        assert_eq!(launches_after_compaction, 3);
        assert!(!closes().contains(&turn_one_session));

        checkpoint::admit(
            &service,
            "ses_agy_compact",
            "msg_2",
            "Continue after compaction",
            5,
        )
        .await;
        let turn_two_done = ycoding_core::exec::spawn({
            let coordinator = coordinator.clone();
            let id = id.clone();
            async move { coordinator.run(&id).await }
        });
        let done = ycoding_core::exec::timeout(std::time::Duration::from_secs(20), async {
            futures_util::select! {
                event = futures_util::FutureExt::fuse(events.recv()) => panic!("turn 2 requested an unexpected launch review: {:?}", event.map(|event| event.type_)),
                done = futures_util::FutureExt::fuse(turn_two_done) => done,
            }
        })
        .await
        .unwrap();
        done.unwrap().unwrap();
        assert_eq!(launches(), launches_after_compaction);
        assert!(closes().contains(&turn_one_session));
        let sessions_after_turn_two = sessions();
        let turn_two_sessions = prompt_sessions();
        assert_eq!(turn_two_sessions.len(), 2);
        assert_ne!(turn_two_sessions[1], turn_two_sessions[0]);
        let recorded_prompts = prompts();
        assert_eq!(recorded_prompts.len(), 2);
        assert_eq!(
            recorded_prompts[0]["params"]["sessionId"].as_str(),
            Some(turn_one_session.as_str())
        );
        assert_eq!(
            recorded_prompts[1]["params"]["sessionId"].as_str(),
            Some(turn_two_sessions[1].as_str())
        );
        let turn_two_text = recorded_prompts[1]["params"]["prompt"][0]["text"]
            .as_str()
            .unwrap();
        assert!(turn_two_text.contains("Previous YCoding conversation, encoded as JSON."));
        assert!(turn_two_text.contains("<conversation-checkpoint>"));
        assert!(turn_two_text.contains("<summary>"));
        assert!(turn_two_text.contains("ship ACP compaction checkpoint handoff"));
        assert!(turn_two_text.contains("Current user request:\nContinue after compaction"));

        checkpoint::admit(
            &service,
            "ses_agy_compact",
            "msg_3",
            "Follow-up after checkpoint",
            6,
        )
        .await;
        let turn_three_done = ycoding_core::exec::spawn({
            let coordinator = coordinator.clone();
            let id = id.clone();
            async move { coordinator.run(&id).await }
        });
        let done = ycoding_core::exec::timeout(std::time::Duration::from_secs(20), async {
            futures_util::select! {
                event = futures_util::FutureExt::fuse(events.recv()) => panic!("turn 3 requested an unexpected launch review: {:?}", event.map(|event| event.type_)),
                done = futures_util::FutureExt::fuse(turn_three_done) => done,
            }
        })
        .await
        .unwrap();
        done.unwrap().unwrap();
        assert_eq!(launches(), launches_after_compaction);
        assert_eq!(sessions().len(), sessions_after_turn_two.len());
        let final_prompt_sessions = prompt_sessions();
        assert_eq!(final_prompt_sessions.len(), 3);
        assert_eq!(final_prompt_sessions[2], final_prompt_sessions[1]);
        let final_prompts = prompts();
        assert_eq!(final_prompts.len(), 3);
        assert_eq!(
            final_prompts[2]["params"]["sessionId"].as_str(),
            Some(final_prompt_sessions[1].as_str())
        );
        assert_eq!(
            final_prompts[2]["params"]["prompt"],
            serde_json::json!([{"type":"text","text":"Follow-up after checkpoint"}])
        );
    }

    #[compio::test]
    async fn antigravity_compaction_with_active_skills_preserves_acp_prompt_format_across_turns_and_resume()
     {
        use std::os::unix::fs::PermissionsExt;
        use ycoding_core::{
            process::guardrails::{Guardrails, Limits, Settings},
            resources::domain_state::DomainState,
            session::{
                autonomy::{ExecutionMode, Service as AutonomyService},
                runner::AntigravityHost,
                skill::{InstructionsFuture, Resolver, SkillsFuture},
            },
            tools::{
                builtin::antigravity::CatalogSource,
                context::policy::LeafPolicy,
                policy::{
                    Authority, Event,
                    helper::{CompactionScope, ModelSelection},
                    permissions::Permissions,
                },
            },
        };
        use ycoding_schema::{guardrail, model::Ref, permission, project_id::ProjectId, skill};
        use ycoding_store::session::ContextStateTable;

        struct SkillFixture(skill::Info);
        impl Resolver for SkillFixture {
            fn list(&self) -> SkillsFuture<'_> {
                let skill = self.0.clone();
                Box::pin(async move { Ok(vec![skill]) })
            }

            fn instructions<'a>(&'a self, info: &'a skill::Info) -> InstructionsFuture<'a> {
                Box::pin(async move {
                    Ok(format!(
                        "<skill_content name=\"{}\">\n{}\n</skill_content>",
                        info.name.as_str().unwrap(),
                        info.content.as_str().unwrap()
                    )
                    .into())
                })
            }
        }

        async fn approve_launch(
            events: &async_channel::Receiver<Event>,
            permissions: &Permissions,
            guardrails: &Guardrails,
            id: &session::Id,
        ) {
            let asked =
                ycoding_core::exec::timeout(std::time::Duration::from_secs(10), events.recv())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(asked.type_, "permission.asked");
            let pending = permissions.list();
            assert_eq!(pending.len(), 1);
            permissions
                .reply(&pending[0].id, permission::Reply("once".into()), None)
                .unwrap();
            let asked =
                ycoding_core::exec::timeout(std::time::Duration::from_secs(10), events.recv())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(asked.type_, "guardrail.asked");
            let pending = guardrails.list_ordered();
            assert_eq!(pending.len(), 1);
            guardrails
                .reply(id, &pending[0].1.id, guardrail::Reply::Once)
                .unwrap();
        }

        let fixture = delegation_filesystem_fixture::Fixture::new();
        let script = include_str!("fixtures/antigravity/acp.sh")
            .replace(
                r#"  *'"method":"session/new"'*)
    case "$line" in
    *'Normal runner fixture instruction'*) printf '%s\n' assembled >> "$marker_dir/instructions" ;;
    esac
    printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"fixture-session","_meta":{"antigravity":{"tier":{"id":"g1-pro-tier","name":"Google AI Pro"}}}}}\n' "$id" ;;"#,
                r#"  *'"method":"session/new"'*)
    case "$line" in
    *'You are a downstream inference provider operating within YCoding.'*'Normal runner fixture instruction'*) printf '%s\n' assembled >> "$marker_dir/instructions" ;;
    esac
    count=0
    if [ -f "$marker_dir/sessions" ]; then count=$(wc -l < "$marker_dir/sessions" | tr -d ' '); fi
    count=$((count + 1))
    session_id="fixture-session-$count"
    printf '%s\n' "$session_id" >> "$marker_dir/sessions"
    printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"%s","_meta":{"antigravity":{"tier":{"id":"g1-pro-tier","name":"Google AI Pro"}}}}}\n' "$id" "$session_id" ;;"#,
            )
            .replace(
                r#"    printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"config_option_update","configOptions":%s}}}\n' "$options"
    printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"usage_update","size":1048576,"used":0}}}' ;;"#,
                r#"    printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"config_option_update","configOptions":%s}}}\n' "$session_id" "$options"
    printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"usage_update","size":1048576,"used":0}}}\n' "$session_id" ;;"#,
            )
            .replace(
                r#"  *'"method":"session/prompt"'*)
    case "$line" in *'"text":"."'*|*'Current user request:\n."'*|*'\"text\":\".\"'*) ;; *) exit 9 ;; esac
    [ -f "$marker_dir/instructions" ] || exit 9
    printf '%s\n' \
      '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Antigravity "}}}}' \
      '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"fixture reply."}}}}'
    printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id" ;;"#,
                r#"  *'"method":"session/prompt"'*)
    [ -f "$marker_dir/instructions" ] || exit 9
    printf '%s\n' "$session_id" >> "$marker_dir/prompt-sessions"
    printf '%s\n' "$line" >> "$marker_dir/prompts"
    printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Antigravity "}}}}\n' "$session_id"
    printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"fixture reply."}}}}\n' "$session_id"
    printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id" ;;"#,
            );
        let executable = fixture.write("agy", &script);
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();

        let store = support::store();
        let directory = fixture.0.to_str().unwrap();
        let mut record = support::record("ses_agy_compact_skills");
        record.directory = directory.into();
        record.agent = Some("build".into());
        store
            .submit(move |tx| {
                ycoding_store::session::SessionTable::insert(tx, &record)?;
                ycoding_store::session::RevisionTable::insert(
                    tx,
                    &ycoding_store::session::Revision {
                        session_id: "ses_agy_compact_skills".into(),
                        revision: 0,
                        parent_revision: None,
                        manifest_digest: None,
                        covered_through_message_id: None,
                        covered_through_seq: None,
                        activation_event_id: None,
                        activation_sequence: None,
                        time_created: 0,
                    },
                )?;
                ContextStateTable::insert(
                    tx,
                    &ycoding_store::session::ContextState {
                        session_id: "ses_agy_compact_skills".into(),
                        status: "active".into(),
                        revision: 0,
                        manifest_digest: None,
                        covered_through_message_id: None,
                        covered_through_seq: None,
                        activated_event_id: None,
                        time_activated: None,
                        error_code: None,
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();

        let skill_path = fixture.write("skills/audit/SKILL.md", "Audit guidance");
        let skill = skill::Info::decode(
            &parse_json(
                &serde_json::json!({
                    "id": "audit",
                    "name": "Audit",
                    "location": skill_path.to_str().unwrap(),
                    "content": "Audit guidance"
                })
                .to_string(),
            )
            .unwrap(),
        )
        .unwrap();
        let mut services = recovery_services(
            &store,
            "http://127.0.0.1:1",
            &fixture.0,
            Vec::new(),
            false,
            registry(),
        );
        services.skill_resolver = Some(Arc::new(SkillFixture(skill)));
        services.compaction.keep_recent_messages = 0;
        services
            .helpers
            .compaction_scopes
            .insert(CompactionScope::Main, ModelSelection::Session);
        let mut build_agent = agent::empty("build".into());
        build_agent.permissions = permission::Ruleset::decode(
            &parse_json(r#"[{"action":"skill","resource":"*","effect":"allow"}]"#).unwrap(),
        )
        .unwrap();
        let mut compaction_agent = agent::empty("compaction".into());
        compaction_agent.model = Some(
            Ref::decode(&parse_json(r#"{"providerID":"openai","id":"gpt-reasoning"}"#).unwrap())
                .unwrap(),
        );
        services.agents =
            DomainState::new(agent::Service::new(vec![build_agent, compaction_agent]));
        services
            .instructions
            .push(ycoding_core::instructions::constant(
                "fixture/antigravity",
                "Normal runner fixture instruction",
            ));
        let service = services.store.clone();
        let (requests, events) = async_channel::unbounded();
        let publish: ycoding_core::tools::policy::Publisher = Arc::new(move |event| {
            if matches!(event.type_, "permission.asked" | "guardrail.asked") {
                requests
                    .try_send(event)
                    .map_err(|error| error.to_string())?;
            }
            Ok(())
        });
        let authority = Authority {
            store: store.client(),
            agents: Arc::new(|_| Some(("build".into(), Vec::new()))),
        };
        let permissions = Permissions::new(
            authority.clone(),
            ProjectId::new("prj_one").unwrap(),
            publish.clone(),
        );
        let guardrails = Guardrails::new(
            authority,
            Settings {
                workdir: directory.into(),
                custom: Arc::new(|| {
                    vec![ycoding_core::process::guardrails::CustomLayer {
                        rules: vec![guardrail::Rule {
                            id: "acp-review".into(),
                            source: guardrail::RuleSource::Custom,
                            decision: guardrail::RuleDecision::Ask,
                            actions: vec!["shell".into()],
                            resources: vec!["*".into()],
                            reason: "Review shell launch".into(),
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
        services.guardrails = guardrails.clone();
        let autonomy = AutonomyService::new(store.client());
        let runner = Arc::new(Local::new(services).with_antigravity(AntigravityHost::new(
            CatalogSource::new(Some(executable.clone()), Some(fixture.0.clone())),
            Some(executable.clone()),
            LeafPolicy {
                permissions: permissions.clone(),
                guardrails: guardrails.clone(),
            },
            autonomy.clone(),
        )));
        let coordinator = Coordinator::new(runner.clone());
        let id = session::Id::new("ses_agy_compact_skills").unwrap();
        autonomy
            .set_execution(&id, ExecutionMode::FullAccess)
            .await
            .unwrap();
        let selected = Ref::decode(
            &parse_json(r#"{"providerID":"antigravity","id":"gemini-4-neon","variant":"low"}"#)
                .unwrap(),
        )
        .unwrap();
        runner
            .switch_model(&coordinator, &id, &selected, None)
            .await
            .unwrap();

        let prompts = || {
            std::fs::read_to_string(fixture.0.join("prompts"))
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                .collect::<Vec<_>>()
        };

        assert!(runner.load_skill(&id, None, &"audit".into()).await.unwrap());
        let turn_one = format!(
            "Objective: verify ACP prompt assembly with skills and compaction. {}",
            "Synthetic context filler for compaction boundary reduction. ".repeat(120)
        );
        checkpoint::admit(&service, "ses_agy_compact_skills", "msg_1", &turn_one, 4).await;
        let run_one = ycoding_core::exec::spawn({
            let coordinator = coordinator.clone();
            let id = id.clone();
            async move { coordinator.run(&id).await }
        });
        approve_launch(&events, &permissions, &guardrails, &id).await;
        run_one.await.unwrap().unwrap();

        let compaction = ycoding_core::exec::spawn({
            let runner = runner.clone();
            let id = id.clone();
            async move { runner.compact(&id, None).await }
        });
        approve_launch(&events, &permissions, &guardrails, &id).await;
        let job = compaction.await.unwrap().unwrap();
        assert_eq!(job.status.as_str(), Some("ended"));

        // Forced resume right after compaction (with restored skill and no remaining User message)
        // anchors on the compaction checkpoint rather than failing with invalid user message format.
        coordinator.run(&id).await.unwrap();
        let after_resume = prompts();
        assert_eq!(after_resume.len(), 2);
        let resume_text = after_resume[1]["params"]["prompt"][0]["text"]
            .as_str()
            .unwrap();
        assert!(
            resume_text.contains(r#"<skill_content name=\"Audit\">"#),
            "{resume_text}"
        );
        assert!(resume_text.contains("Audit guidance"), "{resume_text}");
        assert!(
            resume_text.contains("Current user request:\n<conversation-checkpoint>"),
            "{resume_text}"
        );

        // Next user turn after compaction + restored skill succeeds and preserves all content.
        checkpoint::admit(
            &service,
            "ses_agy_compact_skills",
            "msg_2",
            "Continue with audit skill",
            6,
        )
        .await;
        coordinator.run(&id).await.unwrap();
        let after_turn_two = prompts();
        assert_eq!(after_turn_two.len(), 3);
        assert_eq!(
            after_turn_two[2]["params"]["prompt"],
            serde_json::json!([{"type":"text","text":"Continue with audit skill"}])
        );
        coordinator.shutdown().await.unwrap();
    }

    #[compio::test]
    async fn antigravity_headless_streams_tools_and_reuses_session_across_turns_and_restarts() {
        use std::os::unix::fs::PermissionsExt;
        use ycoding_core::{
            process::guardrails::{Guardrails, Limits, Settings},
            session::{
                autonomy::{ExecutionMode, Service as AutonomyService},
                runner::AntigravityHost,
            },
            tools::policy::{Authority, permissions::Permissions},
            tools::{
                builtin::antigravity::{CatalogSource, Route},
                context::policy::LeafPolicy,
                registry::{DynamicTool, Options},
            },
        };
        use ycoding_schema::{guardrail, model::Ref, permission, project_id::ProjectId};

        let fixture = delegation_filesystem_fixture::Fixture::new();
        let acp_script = include_str!("fixtures/antigravity/acp.sh");
        let acp_helper = fixture.write("acp-helper", acp_script);
        std::fs::set_permissions(&acp_helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let headless_py = fixture.write(
            "headless-driver.py",
            r#"#!/usr/bin/env python3
import json, os, socket, sys, threading, traceback

marker_dir = sys.argv[1]
try:
    argv = sys.argv[2:]
    with open(os.path.join(marker_dir, "headless-argv"), "a", encoding="utf-8") as f:
        f.write(" ".join(argv) + "\n")
    with open(os.path.join(marker_dir, "headless-launches"), "a", encoding="utf-8") as f:
        f.write("launched\n")

    conv = "cid-headless-1"
    for i, arg in enumerate(argv):
        if arg == "--conversation" and i + 1 < len(argv):
            conv = argv[i + 1]

    cfg_path = os.path.join(os.environ["HOME"], ".gemini", "config", "mcp_config.json")
    with open(cfg_path, "r", encoding="utf-8") as f:
        cfg = json.load(f)
    yc = cfg["mcpServers"]["ycoding"]
    sock_path = yc["env"]["YCODING_PROVIDER_MCP_SOCKET"]
    cap = yc["env"]["YCODING_PROVIDER_MCP_CAPABILITY"]

    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.connect(sock_path)
    s.sendall(cap.encode("ascii"))
    rfile = s.makefile("r", encoding="utf-8", buffering=1)
    wfile = s.makefile("w", encoding="utf-8", buffering=1)
    lock = threading.Lock()
    pending = {}

    def reader():
        for line in rfile:
            msg = json.loads(line)
            mid = msg.get("id")
            if mid in pending:
                ev, box = pending[mid]
                box.append(msg)
                ev.set()

    threading.Thread(target=reader, daemon=True).start()

    def rpc(mid, method, params=None):
        ev = threading.Event()
        box = []
        pending[mid] = (ev, box)
        req = {"jsonrpc": "2.0", "id": mid, "method": method}
        if params is not None:
            req["params"] = params
        with lock:
            wfile.write(json.dumps(req) + "\n")
            wfile.flush()
        assert ev.wait(timeout=10), f"timeout waiting for {method}"
        return box[0]

    def notify(method):
        with lock:
            wfile.write(json.dumps({"jsonrpc": "2.0", "method": method}) + "\n")
            wfile.flush()

    rpc(1, "initialize", {
        "protocolVersion": "2026-07-28",
        "capabilities": {},
        "clientInfo": {"name": "fake-agy-headless", "version": "1.0"},
    })
    notify("notifications/initialized")
    listed = rpc(2, "tools/list", {})
    tool_names = sorted(t["name"] for t in listed["result"]["tools"])
    assert "subagent_control" in tool_names, f"missing subagent_control in {tool_names}"
    assert "read" in tool_names, f"missing read in {tool_names}"
    assert "project" not in tool_names, f"non-project session leaked project into {tool_names}"
    assert "denied_tool" not in tool_names, f"denied_tool leaked into {tool_names}"

    sys.stdout.write(json.dumps({
        "event": "init",
        "conversation_id": conv,
        "init": {"cwd": os.getcwd(), "tools": [f"mcp_ycoding_{n}" for n in tool_names], "permission_mode": "request-review"},
    }) + "\n")
    sys.stdout.flush()

    for raw in sys.stdin:
        raw = raw.strip()
        if not raw:
            continue
        with open(os.path.join(marker_dir, "headless-prompts"), "a", encoding="utf-8") as f:
            f.write(raw + "\n")
        msg = json.loads(raw)
        content = msg["message"]["content"]
        if "First headless question" in content:
            sys.stdout.write(json.dumps({"event": "step_update", "step_update": {"conversation_id": conv, "step_index": 0, "state": "DONE", "step_type": "user_input"}}) + "\n")
            sys.stdout.flush()

            sub = rpc(10, "tools/call", {"name": "subagent_control", "arguments": {"action": "list"}})
            rd = rpc(11, "tools/call", {"name": "read", "arguments": {"path": "README.md"}})
            sub_txt = sub["result"]["content"][0]["text"]
            rd_txt = rd["result"]["content"][0]["text"]
            reply = f"Headless reply one: {sub_txt} | {rd_txt}"

            sys.stdout.write(json.dumps({"event": "step_update", "step_update": {"conversation_id": conv, "step_index": 2, "state": "ACTIVE", "step_type": "agent_response", "text_delta": "Headless "}}) + "\n")
            sys.stdout.write(json.dumps({"event": "step_update", "step_update": {"conversation_id": conv, "step_index": 2, "state": "DONE", "step_type": "agent_response", "text_delta": reply[len("Headless "):], "usage": {"input_tokens": 1000, "output_tokens": 20, "thinking_tokens": 5, "cache_read_tokens": 200, "total_tokens": 1020}}}) + "\n")
            sys.stdout.write(json.dumps({"event": "result", "result": {"conversation_id": conv, "status": "SUCCESS", "response": reply, "duration_seconds": 1.2, "num_turns": 1, "usage": {"input_tokens": 1000, "output_tokens": 20, "thinking_tokens": 5, "cache_read_tokens": 200, "total_tokens": 1020}}}) + "\n")
            sys.stdout.flush()
        elif "Follow-up headless question" in content:
            sys.stdout.write(json.dumps({"event": "step_update", "step_update": {"conversation_id": conv, "step_index": 3, "state": "DONE", "step_type": "agent_response", "text_delta": "Headless reply two.", "usage": {"input_tokens": 150, "output_tokens": 10, "thinking_tokens": 2, "cache_read_tokens": 1100, "total_tokens": 160}}}) + "\n")
            sys.stdout.write(json.dumps({"event": "result", "result": {"conversation_id": conv, "status": "SUCCESS", "response": "Headless reply two.", "duration_seconds": 2.0, "num_turns": 2, "usage": {"input_tokens": 1150, "output_tokens": 30, "thinking_tokens": 7, "cache_read_tokens": 1300, "total_tokens": 1180}}}) + "\n")
            sys.stdout.flush()
        elif "After restart headless question" in content:
            sys.stdout.write(json.dumps({"event": "step_update", "step_update": {"conversation_id": conv, "step_index": 4, "state": "DONE", "step_type": "agent_response", "text_delta": "Resumed after restart.", "usage": {"input_tokens": 200, "output_tokens": 12, "thinking_tokens": 3, "cache_read_tokens": 1250, "total_tokens": 212}}}) + "\n")
            sys.stdout.write(json.dumps({"event": "result", "result": {"conversation_id": conv, "status": "SUCCESS", "response": "Resumed after restart.", "duration_seconds": 0.9, "num_turns": 3, "usage": {"input_tokens": 200, "output_tokens": 12, "thinking_tokens": 3, "cache_read_tokens": 1250, "total_tokens": 212}}}) + "\n")
            sys.stdout.flush()
        else:
            sys.exit(9)
except Exception:
    with open(os.path.join(marker_dir, "headless-err"), "a", encoding="utf-8") as f:
        traceback.print_exc(file=f)
    sys.exit(1)
"#,
        );
        std::fs::set_permissions(&headless_py, std::fs::Permissions::from_mode(0o700)).unwrap();
        let script = format!(
            r#"#!/bin/sh
if [ "$3" = models ] || [ "$3" = acp ]; then
  exec "{acp_helper}" "$@"
fi
exec /usr/bin/python3 "{headless_py}" "$(dirname "$0")" "$@"
"#,
            acp_helper = acp_helper.display(),
            headless_py = headless_py.display(),
        );
        let executable = fixture.write("agy", &script);
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();

        let store = support::store();
        let directory = fixture.0.to_str().unwrap();
        let mut record = support::record("ses_agy_headless");
        record.directory = directory.into();
        record.agent = Some("build".into());
        store
            .submit(move |tx| ycoding_store::session::SessionTable::insert(tx, &record))
            .unwrap()
            .await
            .unwrap();

        let build_tools = || {
            let tools = registry();
            let registration = tools
                .register(
                    vec![
                        (
                            "subagent_control".into(),
                            Arc::new(DynamicTool::new(
                                "Control YCoding subagents",
                                parse_json(
                                    r#"{"type":"object","properties":{"action":{"type":"string"}},"required":["action"]}"#,
                                )
                                .unwrap(),
                                None,
                                Some("subagent_control".into()),
                                |_, _| {
                                    Box::pin(async {
                                        Ok(ycoding_ai::llm::ToolOutput {
                                            structured: parse_json(r#"{"subagents":0}"#).unwrap(),
                                            content: vec![ycoding_schema::llm::ToolContent::Text(
                                                ycoding_schema::llm::ToolTextContent {
                                                    text: "subagents=0".into(),
                                                },
                                            )],
                                        })
                                    })
                                },
                            )),
                        ),
                        (
                            "read".into(),
                            Arc::new(DynamicTool::new(
                                "Read a workspace file",
                                parse_json(
                                    r#"{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}"#,
                                )
                                .unwrap(),
                                None,
                                Some("read".into()),
                                |_, _| {
                                    Box::pin(async {
                                        Ok(ycoding_ai::llm::ToolOutput {
                                            structured: parse_json(r#"{"content":"readme"}"#)
                                                .unwrap(),
                                            content: vec![ycoding_schema::llm::ToolContent::Text(
                                                ycoding_schema::llm::ToolTextContent {
                                                    text: "readme".into(),
                                                },
                                            )],
                                        })
                                    })
                                },
                            )),
                        ),
                        (
                            "project".into(),
                            Arc::new(DynamicTool::new(
                                "Coordinate YCoding project",
                                parse_json(
                                    r#"{"type":"object","properties":{"action":{"type":"string"}},"required":["action"]}"#,
                                )
                                .unwrap(),
                                None,
                                Some("project".into()),
                                |_, _| {
                                    Box::pin(async {
                                        Ok(ycoding_ai::llm::ToolOutput {
                                            structured: parse_json(r#"{"state":"active"}"#).unwrap(),
                                            content: vec![ycoding_schema::llm::ToolContent::Text(
                                                ycoding_schema::llm::ToolTextContent {
                                                    text: "project=active".into(),
                                                },
                                            )],
                                        })
                                    })
                                },
                            )),
                        ),
                        (
                            "denied_tool".into(),
                            Arc::new(DynamicTool::new(
                                "Denied by YCoding permissions",
                                parse_json(r#"{"type":"object","properties":{}}"#).unwrap(),
                                None,
                                Some("denied_tool".into()),
                                |_, _| {
                                    Box::pin(async {
                                        panic!("denied_tool must never be exposed or executed");
                                    })
                                },
                            )),
                        ),
                    ],
                    Options::direct(),
                )
                .unwrap();
            (tools, registration)
        };

        let mut registrations = Vec::new();
        let mut make_services = |guardrails: &Guardrails| {
            let (tools, registration) = build_tools();
            registrations.push(registration);
            let mut services = recovery_services(
                &store,
                "http://127.0.0.1:1",
                &fixture.0,
                Vec::new(),
                false,
                tools,
            );
            let mut build_agent = agent::empty("build".into());
            build_agent.permissions = permission::Ruleset::decode(
                &parse_json(
                    r#"[{"action":"*","resource":"*","effect":"allow"},{"action":"denied_tool","resource":"*","effect":"deny"}]"#,
                )
                .unwrap(),
            )
            .unwrap();
            services.agents =
                ycoding_core::resources::domain_state::DomainState::new(agent::Service::new(vec![
                    build_agent,
                ]));
            let mut catalog = (*services.models.catalog()).clone();
            catalog.set_antigravity_route(Route::Headless);
            services.models.replace(catalog).unwrap();
            services.guardrails = guardrails.clone();
            services
        };
        let (requests, events) = async_channel::unbounded();
        let publish: ycoding_core::tools::policy::Publisher = Arc::new(move |event| {
            if matches!(event.type_, "permission.asked" | "guardrail.asked") {
                requests
                    .try_send(event)
                    .map_err(|error| error.to_string())?;
            }
            Ok(())
        });
        let authority = Authority {
            store: store.client(),
            agents: Arc::new(|_| {
                Some((
                    "build".into(),
                    permission::Ruleset::decode(
                        &parse_json(r#"[{"action":"denied_tool","resource":"*","effect":"deny"}]"#)
                            .unwrap(),
                    )
                    .unwrap(),
                ))
            }),
        };
        let permissions = Permissions::new(
            authority.clone(),
            ProjectId::new("prj_one").unwrap(),
            publish.clone(),
        );
        let guardrails = Guardrails::new(
            authority,
            Settings {
                workdir: directory.into(),
                custom: Arc::new(|| {
                    vec![ycoding_core::process::guardrails::CustomLayer {
                        rules: vec![guardrail::Rule {
                            id: "headless-review".into(),
                            source: guardrail::RuleSource::Custom,
                            decision: guardrail::RuleDecision::Ask,
                            actions: vec!["shell".into()],
                            resources: vec!["*".into()],
                            reason: "Review shell launch".into(),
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
        let autonomy = AutonomyService::new(store.client());
        let catalog_source = CatalogSource::new(Some(executable.clone()), Some(fixture.0.clone()));
        let make_host = || {
            AntigravityHost::new(
                catalog_source.clone(),
                Some(executable.clone()),
                LeafPolicy {
                    permissions: permissions.clone(),
                    guardrails: guardrails.clone(),
                },
                autonomy.clone(),
            )
        };

        let runner = Arc::new(Local::new(make_services(&guardrails)).with_antigravity(make_host()));
        let coordinator = Coordinator::new(runner.clone());
        let id = session::Id::new("ses_agy_headless").unwrap();
        let selected = Ref::decode(
            &parse_json(r#"{"providerID":"antigravity","id":"gemini-4-neon","variant":"low"}"#)
                .unwrap(),
        )
        .unwrap();
        runner
            .switch_model(&coordinator, &id, &selected, None)
            .await
            .unwrap();

        let service = ycoding_core::session::store::Service::new(store.client());

        // Sandboxed execution asks sandbox_escalation; a rejection launches nothing.
        checkpoint::admit(&service, "ses_agy_headless", "msg_h0", "blocked", 3).await;
        let done = ycoding_core::exec::spawn({
            let coordinator = coordinator.clone();
            let id = id.clone();
            async move { coordinator.run(&id).await }
        });
        let asked = ycoding_core::exec::timeout(std::time::Duration::from_secs(10), events.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(asked.type_, "permission.asked");
        let pending = permissions.list();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].action.as_str(), Some("sandbox_escalation"));
        assert_eq!(
            pending[0].resources,
            vec![executable.display().to_string().into()]
        );
        permissions
            .reply(&pending[0].id, permission::Reply("reject".into()), None)
            .unwrap();
        let sandbox_err = done.await.unwrap().unwrap_err().to_string();
        assert!(
            sandbox_err.contains(
                "Running the Antigravity CLI outside the sandbox was not approved. Approve the sandbox escalation or switch this Session to Full Access in /autonomous."
            ),
            "expected the rejected escalation while Sandboxed, got: {sandbox_err}"
        );
        assert!(!fixture.0.join("headless-launches").exists());

        autonomy
            .set_execution(&id, ExecutionMode::FullAccess)
            .await
            .unwrap();

        // Turn 1: fresh headless process calls YCoding subagent_control and project tools through the private MCP bridge.
        checkpoint::admit(
            &service,
            "ses_agy_headless",
            "msg_h1",
            "First headless question",
            4,
        )
        .await;
        let done = ycoding_core::exec::spawn({
            let coordinator = coordinator.clone();
            let id = id.clone();
            async move { coordinator.run(&id).await }
        });
        let asked = ycoding_core::exec::timeout(std::time::Duration::from_secs(10), events.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(asked.type_, "permission.asked");
        let pending = permissions.list();
        assert_eq!(pending.len(), 1);
        permissions
            .reply(&pending[0].id, permission::Reply("once".into()), None)
            .unwrap();
        let asked = ycoding_core::exec::timeout(std::time::Duration::from_secs(10), events.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(asked.type_, "guardrail.asked");
        let pending = guardrails.list_ordered();
        assert_eq!(pending.len(), 1);
        guardrails
            .reply(&id, &pending[0].1.id, guardrail::Reply::Once)
            .unwrap();
        if let Err(err) = done.await.unwrap() {
            let py_err =
                std::fs::read_to_string(fixture.0.join("headless-err")).unwrap_or_default();
            panic!("Turn 1 failed: {err}\npython stderr:\n{py_err}");
        }
        assert_eq!(
            std::fs::read_to_string(fixture.0.join("headless-launches"))
                .unwrap()
                .lines()
                .count(),
            1
        );

        let messages = service.context(&id).unwrap();
        let tool_names_executed: Vec<String> = messages
            .iter()
            .filter_map(|message| match message {
                ycoding_schema::session_message::Info::Assistant(assistant) => Some(assistant),
                _ => None,
            })
            .flat_map(|assistant| assistant.content.iter())
            .filter_map(|part| match part {
                ycoding_schema::session_message::AssistantContent::Tool(tool) => {
                    assert!(
                        matches!(
                            tool.state,
                            ycoding_schema::session_message::ToolState::Completed(_)
                        ),
                        "expected completed YCoding tool state: {tool:?}"
                    );
                    tool.name.as_str().map(str::to_owned)
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            tool_names_executed,
            vec!["subagent_control".to_owned(), "read".to_owned()]
        );

        // Turn 2: reuses the exact warm headless process without re-launching or re-asking.
        checkpoint::admit(
            &service,
            "ses_agy_headless",
            "msg_h2",
            "Follow-up headless question",
            5,
        )
        .await;
        let done = ycoding_core::exec::spawn({
            let coordinator = coordinator.clone();
            let id = id.clone();
            async move { coordinator.run(&id).await }
        });
        let settled = ycoding_core::exec::timeout(std::time::Duration::from_secs(10), async {
            futures_util::select! {
                event = futures_util::FutureExt::fuse(events.recv()) => panic!("turn 2 triggered unexpected launch review: {:?}", event.map(|e| e.type_)),
                done = futures_util::FutureExt::fuse(done) => done,
            }
        })
        .await
        .unwrap();
        settled.unwrap().unwrap();
        assert_eq!(
            std::fs::read_to_string(fixture.0.join("headless-launches"))
                .unwrap()
                .lines()
                .count(),
            1,
            "turn 2 must reuse the live headless process"
        );

        // Turn 3 after runtime restart: resumes persisted conversation via --conversation cid-headless-1.
        coordinator.shutdown().await.unwrap();
        let restarted = Coordinator::new(Arc::new(
            Local::new(make_services(&guardrails)).with_antigravity(make_host()),
        ));
        checkpoint::admit(
            &service,
            "ses_agy_headless",
            "msg_h3",
            "After restart headless question",
            6,
        )
        .await;
        let done = ycoding_core::exec::spawn({
            let coordinator = restarted.clone();
            let id = id.clone();
            async move { coordinator.run(&id).await }
        });
        let asked = ycoding_core::exec::timeout(std::time::Duration::from_secs(10), events.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(asked.type_, "permission.asked");
        permissions
            .reply(
                &permissions.list()[0].id,
                permission::Reply("once".into()),
                None,
            )
            .unwrap();
        let asked = ycoding_core::exec::timeout(std::time::Duration::from_secs(10), events.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(asked.type_, "guardrail.asked");
        guardrails
            .reply(
                &id,
                &guardrails.list_ordered()[0].1.id,
                guardrail::Reply::Once,
            )
            .unwrap();
        if let Err(err) = done.await.unwrap() {
            let py_err =
                std::fs::read_to_string(fixture.0.join("headless-err")).unwrap_or_default();
            panic!("Turn 1 failed: {err}\npython stderr:\n{py_err}");
        }

        let argv_lines: Vec<String> = std::fs::read_to_string(fixture.0.join("headless-argv"))
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(argv_lines.len(), 2);
        for argv in &argv_lines {
            assert!(!argv.contains("--dangerously-skip-permissions"));
            assert!(argv.contains("\"allow\":[\"mcp(ycoding/*)\"]"));
            assert!(argv.contains("\"ask\":[]"));
            assert!(argv.contains("\"deny\":["));
            for action in [
                "read_file",
                "write_file",
                "command",
                "read_url",
                "execute_url",
                "download_url",
                "subagent",
            ] {
                assert!(
                    argv.contains(&format!("\"{action}(*)\"")),
                    "missing deny for {action}: {argv}"
                );
            }
            assert!(!argv.contains("\"mcp(*)\""));
        }
        assert!(argv_lines[0].contains("--input-format stream-json"));
        assert!(argv_lines[0].contains("--output-format stream-json"));
        assert!(argv_lines[0].contains("--model gemini-4-neon-low"));
        assert!(!argv_lines[0].contains("--conversation"));
        assert!(argv_lines[1].contains("--conversation cid-headless-1"));

        let prompt_lines: Vec<serde_json::Value> =
            std::fs::read_to_string(fixture.0.join("headless-prompts"))
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
        assert_eq!(prompt_lines.len(), 3);
        assert_eq!(
            prompt_lines[1]["message"]["content"].as_str(),
            Some("Follow-up headless question")
        );
        assert_eq!(
            prompt_lines[2]["message"]["content"].as_str(),
            Some("After restart headless question")
        );

        let requests = ycoding_store::resources::requests(
            &store.snapshot().unwrap(),
            id.as_lossless(),
            ycoding_store::IndexOrder::Ascending,
            None,
            10,
        )
        .unwrap();
        // Turn 1 has 3 logical requests (initial -> subagent_control result -> project result -> final),
        // plus Turn 2 and Turn 3 = 5 logical requests total.
        assert_eq!(requests.len(), 5);
        let usage = |index: usize| {
            let row = &requests[index].record;
            let tokens = row.tokens.domain().unwrap();
            (
                tokens.input.get(),
                tokens.output.get(),
                tokens.reasoning.get(),
                tokens.cache.read.get(),
            )
        };
        assert_eq!(usage(2), (1000.0, 15.0, 5.0, 200.0));
        assert_eq!(usage(3), (150.0, 8.0, 2.0, 1100.0));
        assert_eq!(usage(4), (200.0, 9.0, 3.0, 1250.0));

        restarted.shutdown().await.unwrap();
    }
}
