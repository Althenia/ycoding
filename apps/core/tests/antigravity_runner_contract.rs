#![cfg(unix)]

const SETTINGS_PATTERN: &str = r#"*'"modelProvider":""'*'"useG1Credits":false'*'"agentMode":""'*'"toolPermission":"strict"'*'"allowNonWorkspaceAccess":false'*'"deny":['*'"read_file(*)"'*'"write_file(*)"'*'"command(*)"'*'"unsandboxed(*)"'*'"read_url(*)"'*'"execute_url(*)"'*'"download_url(*)"'*'"subagent(*)"'*'"ask":["mcp(*)"]'*) ;;"#;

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
    *'Tight sample'*) printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"usage_update","size":20000,"used":19000}}}' ;;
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
    *'New sample'*|*'Zero sample'*|*'Tight sample'*|*'Over budget'*) usage='' ;;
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
        let admitted = |store: &ycoding_store::Store| {
            ycoding_core::session::store::Service::new(store.client())
                .log(&id, None, 200)
                .unwrap()
                .events
                .into_iter()
                .filter(|entry| {
                    entry.event.0.event_type.as_str() == Some("session.compaction.admitted")
                })
                .map(|entry| ycoding_schema::stringify_json(&entry.event.0.data.encode()))
                .collect::<Vec<_>>()
        };
        assert!(admitted(&store).is_empty());
        checkpoint::admit(&service, "ses_agy_contract", "msg_tight", "Tight sample", 9).await;
        coordinator.run(&id).await.unwrap();
        assert!(
            admitted(&store).is_empty(),
            "a continued conversation within its live window proceeds"
        );
        checkpoint::admit(&service, "ses_agy_contract", "msg_over", "Over budget", 10).await;
        let outcome =
            ycoding_core::exec::timeout(std::time::Duration::from_secs(20), coordinator.run(&id))
                .await;
        let admitted = admitted(&store);
        let refused = format!("{outcome:?}");
        assert!(
            admitted
                .iter()
                .any(|payload| payload.contains(r#""safeInputTokens":15904"#))
                || refused.contains("/15904 tokens"),
            "the live 20,000-token window minus the 4,096 margin caps the gate: {admitted:?} {refused}"
        );
    }

    #[compio::test]
    async fn antigravity_gate_keeps_the_last_reported_context_across_turns_without_usage() {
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
        let usage = |used: u64, size: u64| {
            format!(
                r#"printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"fixture-session","update":{{"sessionUpdate":"usage_update","size":{size},"used":{used}}}}}}}' ;;"#
            )
        };
        let script = include_str!("fixtures/antigravity/acp.sh")
            .replace(
                "    case \"$line\" in *'\"text\":\".\"'*|*'Current user request:\\n.\"'*|*'\\\"text\\\":\\\".\\\"'*) ;; *) exit 9 ;; esac",
                "    :",
            )
            .replace(
            "    [ -f \"$marker_dir/instructions\" ] || exit 9",
            &format!(
                "    [ -f \"$marker_dir/instructions\" ] || exit 9\n    case \"$line\" in\n    *'Reported sample'*) {}\n    *'Near the limit'*) {}\n    esac",
                usage(17_000, 129_000),
                usage(128_000, 129_000),
            ),
        );
        assert!(!script.contains(r#"*'"text":"."'*"#));
        assert!(script.contains(SETTINGS_PATTERN));
        assert!(script.contains("Reported sample"));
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
        let admitted = |store: &ycoding_store::Store| {
            ycoding_core::session::store::Service::new(store.client())
                .log(&id, None, 200)
                .unwrap()
                .events
                .into_iter()
                .filter(|entry| {
                    entry.event.0.event_type.as_str() == Some("session.compaction.admitted")
                })
                .count()
        };
        let (big, silent) = ("x".repeat(170_000), "x".repeat(100_000));
        for (message, text, now) in [
            ("msg_one", format!("Reported sample {big}"), 4),
            ("msg_two", format!("Silent follow-up {silent}"), 5),
            ("msg_three", format!("Next question {silent}"), 6),
        ] {
            checkpoint::admit(&service, "ses_agy_contract", message, &text, now).await;
            let completion = ycoding_core::exec::spawn({
                let coordinator = coordinator.clone();
                let id = id.clone();
                async move { coordinator.run(&id).await }
            });
            if message == "msg_one" {
                let asked =
                    ycoding_core::exec::timeout(std::time::Duration::from_secs(10), events.recv())
                        .await
                        .unwrap()
                        .unwrap();
                assert_eq!(asked.type_, "permission.asked");
                let pending = permissions.list();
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
                guardrails
                    .reply(&id, &pending[0].1.id, guardrail::Reply::Once)
                    .unwrap();
            }
            ycoding_core::exec::timeout(std::time::Duration::from_secs(20), completion)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(
                admitted(&store),
                0,
                "{message}: the downstream reported 17,000 of 129,000 tokens, so the gate must not compact"
            );
        }
        assert_eq!(
            launches(),
            2,
            "one metadata probe and one private ACP process"
        );
        checkpoint::admit(
            &service,
            "ses_agy_contract",
            "msg_four",
            "Near the limit",
            7,
        )
        .await;
        coordinator.run(&id).await.unwrap();
        assert_eq!(admitted(&store), 0);
        checkpoint::admit(
            &service,
            "ses_agy_contract",
            "msg_five",
            "Silent after high use",
            8,
        )
        .await;
        let outcome =
            ycoding_core::exec::timeout(std::time::Duration::from_secs(20), coordinator.run(&id))
                .await;
        let refused = format!("{outcome:?}");
        assert!(
            admitted(&store) > 0 || refused.contains("/124904 tokens"),
            "a reported 128,000 of 129,000 tokens still gates the next silent turn: {refused}"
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
    *'Tools are disabled for this response'*)
      case "$line" in
      *'eagerMcpServers'*|*'YCODING_PROVIDER_MCP_'*) printf '%s\n' exposed >> "$marker_dir/recovery-bridge" ;;
      *'"mcpServers":[]'*) ;;
      *) printf '%s\n' invalid >> "$marker_dir/recovery-bridge" ;;
      esac
      printf '%s\n' recovery >> "$marker_dir/recovery-session" ;;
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
        let mut completion = ycoding_core::exec::spawn({
            let coordinator = coordinator.clone();
            let id = id.clone();
            async move { coordinator.run(&id).await }
        });
        let asked = ycoding_core::exec::timeout(std::time::Duration::from_secs(10), async {
            futures_util::select! {
                event = futures_util::FutureExt::fuse(events.recv()) => event.unwrap(),
                done = futures_util::FutureExt::fuse(&mut completion) => panic!("runner settled before launch review: {done:?}"),
            }
        })
        .await
        .expect("runner did not request launch review");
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
        assert!(
            !fixture.0.join("recovery-bridge").exists(),
            "text-only recovery must not register or disclose a bridge"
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
        assert_eq!(prompt_sessions.len(), 4);
        assert_ne!(
            prompt_sessions[2], prompt_sessions[3],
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
            assert_eq!(pending[0].action.as_str(), Some("shell"));
            assert_eq!(&pending[0].session_id, id);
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
        assert_eq!(autonomy.execution(&id).unwrap(), ExecutionMode::Sandboxed);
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
    async fn antigravity_goal_synthesis_and_start_use_the_session_route_and_leave_no_process() {
        use std::os::unix::fs::PermissionsExt;
        use ycoding_core::{
            process::guardrails::{Guardrails, Limits, Settings},
            resources::{agent as agents, domain_state::DomainState},
            session::{
                autonomy::{ExecutionMode, Goal, Service as AutonomyService, SteerDecision},
                goal,
                runner::AntigravityHost,
            },
            tools::{
                builtin::antigravity::CatalogSource,
                code_mode::Cancellation,
                context::policy::LeafPolicy,
                policy::{
                    Authority,
                    helper::{ModelSelection, Role},
                    permissions::Permissions,
                },
            },
        };
        use ycoding_schema::{model::Ref, permission, project_id::ProjectId};

        let fixture = delegation_filesystem_fixture::Fixture::new();
        let script = include_str!("fixtures/antigravity/acp.sh")
            .replace(
                "'{\"modelProvider\":\"\",\"useG1Credits\":false}') ;;",
                "'{\"modelProvider\":\"\",\"useG1Credits\":false}') ;;\n*'\"agentMode\":\"\"'*'\"allowNonWorkspaceAccess\":false'*'\"modelProvider\":\"\"'*'\"deny\":['*'\"read_file(*)\"'*'\"write_file(*)\"'*'\"command(*)\"'*'\"unsandboxed(*)\"'*'\"read_url(*)\"'*'\"execute_url(*)\"'*'\"download_url(*)\"'*'\"subagent(*)\"'*'\"mcp(*)\"]'*'\"toolPermission\":\"strict\"'*'\"useG1Credits\":false'*) ;;",
            )
            .replace(
                "    *'\"configId\":\"thought_level\"'*'\"value\":\"low\"'*) thought=low; printf '%s\\n' low >> \"$marker_dir/variant\" ;;",
                "    *'\"configId\":\"thought_level\"'*'\"value\":\"low\"'*) thought=low; printf '%s\\n' low >> \"$marker_dir/variant\" ;;\n    *'\"configId\":\"thought_level\"'*'\"value\":\"high\"'*) thought=high; printf '%s\\n' high >> \"$marker_dir/variant\" ;;",
            )
            .replace(
                "    case \"$line\" in *'\"text\":\".\"'*|*'Current user request:\\n.\"'*|*'\\\"text\\\":\\\".\\\"'*) ;; *) exit 9 ;; esac",
                "    printf '%s\\n' \"$line\" >> \"$marker_dir/prompts\"",
            )
            .replace("    [ -f \"$marker_dir/instructions\" ] || exit 9\n", "");
        assert!(script.contains("*'\"mcp(*)\"]'*"));
        assert!(script.contains("*'\"value\":\"high\"'*"));
        assert!(script.contains("$marker_dir/prompts"));
        assert!(!script.contains("instructions\" ] || exit 9"));
        let executable = fixture.write("agy", &script);
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let store = support::store();
        let directory = fixture.0.to_str().unwrap();
        let mut record = support::record("ses_agy_goal");
        record.directory = directory.into();
        record.agent = Some("build".into());
        store
            .submit(move |tx| ycoding_store::session::SessionTable::insert(tx, &record))
            .unwrap()
            .await
            .unwrap();
        let services = |goal_model: Option<&str>| {
            let mut services = recovery_services(
                &store,
                "http://127.0.0.1:1",
                &fixture.0,
                Vec::new(),
                false,
                registry(),
            );
            if let Some(goal_model) = goal_model {
                services.helpers.models.insert(
                    Role::Goal,
                    ModelSelection::Model(
                        Ref::decode(
                            &parse_json(&format!(
                                r#"{{"providerID":"openai","id":"{goal_model}"}}"#
                            ))
                            .unwrap(),
                        )
                        .unwrap(),
                    ),
                );
            }
            services
        };
        let build_rules = Arc::new(std::sync::Mutex::new(
            permission::Ruleset::decode(
                &parse_json(r#"[{"action":"shell","resource":"*","effect":"allow"}]"#).unwrap(),
            )
            .unwrap(),
        ));
        let authority = Authority {
            store: store.client(),
            agents: Arc::new({
                let build_rules = build_rules.clone();
                move |agent| match agent.and_then(|agent| agent.as_str()) {
                    Some("goal") => Some(("goal".into(), goal::agent().permissions)),
                    _ => Some(("build".into(), build_rules.lock().unwrap().clone())),
                }
            }),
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
        let permissions = Permissions::new(
            authority.clone(),
            ProjectId::new("prj_one").unwrap(),
            publish.clone(),
        );
        let guardrails = Guardrails::new(
            authority,
            Settings {
                workdir: directory.into(),
                custom: Arc::new(Vec::new),
                enabled: true,
                limits: Limits::default(),
            },
            publish,
        );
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
        let runner = Arc::new(Local::new(services(None)).with_antigravity(host()));
        let coordinator = Coordinator::new(runner.clone());
        let id = session::Id::new("ses_agy_goal").unwrap();
        autonomy
            .set_execution(&id, ExecutionMode::FullAccess)
            .await
            .unwrap();
        let selected = Ref::decode(
            &parse_json(r#"{"providerID":"antigravity","id":"gemini-4-neon","variant":"high"}"#)
                .unwrap(),
        )
        .unwrap();
        runner
            .switch_model(&coordinator, &id, &selected, None)
            .await
            .unwrap();
        let sessions = ycoding_core::session::store::Service::new(store.client());
        let location = sessions.get(&id).unwrap().unwrap().location;
        let goal_service = |generate: Arc<Local>| {
            let agents = DomainState::new(agents::Service::new(vec![goal::agent()]));
            let location = location.clone();
            goal::Service::new(
                sessions.clone(),
                Arc::new(move |requested| {
                    (requested == &location).then(|| goal::Environment {
                        decisions: None,
                        location: location.clone(),
                        agents: agents.clone(),
                        generate: generate.clone(),
                    })
                }),
            )
        };
        let prompts = || {
            std::fs::read_to_string(fixture.0.join("prompts"))
                .map(|text| text.lines().map(str::to_owned).collect::<Vec<_>>())
                .unwrap_or_default()
        };
        let launches = || {
            std::fs::read_to_string(fixture.0.join("launches"))
                .map(|text| text.lines().count())
                .unwrap_or_default()
        };
        let running = || {
            String::from_utf8(
                std::process::Command::new("pgrep")
                    .arg("-f")
                    .arg(&executable)
                    .output()
                    .unwrap()
                    .stdout,
            )
            .unwrap()
            .lines()
            .count()
        };
        let settled = || async {
            for _ in 0..50 {
                if running() == 0 {
                    return 0;
                }
                ycoding_core::exec::sleep(std::time::Duration::from_millis(100)).await;
            }
            running()
        };
        async fn within<T>(future: impl std::future::Future<Output = T>) -> T {
            ycoding_core::exec::timeout(std::time::Duration::from_secs(30), future)
                .await
                .expect("goal helper settles")
        }
        let session = sessions.get(&id).unwrap().unwrap();
        let service = goal_service(runner.clone());
        let cancellation = Cancellation::default();

        let synthesized =
            within(service.synthesize(&session, "Fix the migration", &cancellation)).await;
        assert_eq!(synthesized, Ok("Antigravity fixture reply.".to_owned()));
        let started = within(service.start(
            &session,
            &Goal::new("Fix the migration", None, None),
            &cancellation,
        ))
        .await;
        assert_eq!(
            started,
            Ok(SteerDecision::continue_with("Antigravity fixture reply.").unwrap())
        );
        let sent = prompts();
        assert_eq!(sent.len(), 2, "one ACP prompt per goal helper call");
        assert!(sent[0].contains("Goal synthesis request:\\nFix the migration"));
        assert!(sent[1].contains("Goal steer request:"));
        assert!(
            events.try_recv().is_err(),
            "an allowed launch asks for no review"
        );
        assert_eq!(
            settled().await,
            0,
            "each goal helper closes its agy acp process"
        );
        let reached = launches();

        let cancelled = Cancellation::default();
        cancelled.cancel();
        assert_eq!(
            within(service.synthesize(&session, "Fix the migration", &cancelled)).await,
            Err(goal::Error::Interrupted)
        );
        assert_eq!(
            prompts().len(),
            2,
            "a cancelled goal helper sends no prompt"
        );
        assert_eq!(settled().await, 0);

        *build_rules.lock().unwrap() = permission::Ruleset::decode(
            &parse_json(r#"[{"action":"shell","resource":"*","effect":"deny"}]"#).unwrap(),
        )
        .unwrap();
        assert!(
            within(service.synthesize(&session, "Fix the migration", &cancellation))
                .await
                .is_err()
        );
        assert_eq!(
            prompts().len(),
            2,
            "a configured shell deny blocks the goal helper launch"
        );
        assert_eq!(launches(), reached, "a denied launch never starts agy");
        assert_eq!(settled().await, 0);

        *build_rules.lock().unwrap() = permission::Ruleset::decode(
            &parse_json(r#"[{"action":"shell","resource":"*","effect":"allow"}]"#).unwrap(),
        )
        .unwrap();
        let overridden =
            Arc::new(Local::new(services(Some("gpt-reasoning"))).with_antigravity(host()));
        let _ = within(goal_service(overridden).synthesize(
            &session,
            "Fix the migration",
            &cancellation,
        ))
        .await;
        assert_eq!(
            prompts().len(),
            2,
            "helper_models.goal overrides the Antigravity Session model"
        );
        assert_eq!(launches(), reached);
        coordinator.shutdown().await.unwrap();
    }
}
