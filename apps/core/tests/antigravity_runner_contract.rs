#![cfg(unix)]

mod runner {
    include!("session_runner_integration.rs");

    #[tokio::test]
    async fn antigravity_follow_ups_continue_the_live_session_and_restarts_replay_history_once() {
        use std::os::unix::fs::PermissionsExt;
        use ycoding_core::{
            platform::sandbox,
            process::guardrails::{Guardrails, Limits, Paths, Settings},
            session::runner::AntigravityHost,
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
    *'First question'*) usage=',"usage":{"inputTokens":80,"cachedReadTokens":20,"outputTokens":8,"thoughtTokens":3,"totalTokens":108}' ;;
    *) exit 9 ;;
    esac
    printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"%s}}\n' "$id" "$usage" ;;"#,
            );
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
        services
            .instructions
            .push(ycoding_core::instructions::constant(
                "fixture/antigravity",
                "Normal runner fixture instruction",
            ));
        let service = services.store.clone();
        let (requests, mut events) = mpsc::unbounded_channel();
        let publish: ycoding_core::tools::policy::Publisher = Arc::new(move |event| {
            if matches!(event.type_, "permission.asked" | "guardrail.asked") {
                requests.send(event).map_err(|error| error.to_string())?;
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
            permissions.clone(),
            Settings {
                paths: Paths {
                    workdir: directory.into(),
                    project: "/project".into(),
                    home: "/home/operator".into(),
                    tmpdir: None,
                    trusted_paths: vec![],
                },
                global_roots: vec![],
                custom: Arc::new(Vec::new),
                enabled: true,
                limits: Limits::default(),
                decide_reviews: false,
                decide_hard_reviews: true,
            },
            publish,
        );
        services.guardrails = guardrails.clone();
        let host = || {
            AntigravityHost::new(
                CatalogSource::new(Some(executable.clone()), Some(fixture.0.clone())),
                Some(executable.clone()),
                LeafPolicy {
                    permissions: permissions.clone(),
                    guardrails: guardrails.clone(),
                },
                sandbox::Mode::Disabled,
            )
        };
        let runner = Arc::new(Local::new(services).with_antigravity(host()));
        let coordinator = Coordinator::new(runner.clone());
        let id = session::Id::new("ses_agy_contract").unwrap();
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
            ("msg_bar", "Follow-up question", 5, false, Some(42_000)),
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
            let completion = tokio::spawn({
                let coordinator = coordinator.clone();
                let id = id.clone();
                async move { coordinator.run(&id).await }
            });
            if launch {
                let asked = tokio::time::timeout(std::time::Duration::from_secs(10), events.recv())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(asked.type_, "permission.asked");
                let pending = permissions.list();
                assert_eq!(pending.len(), 1);
                permissions
                    .reply(&pending[0].id, permission::Reply("once".into()), None)
                    .unwrap();
                let asked = tokio::time::timeout(std::time::Duration::from_secs(10), events.recv())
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
            let done = tokio::time::timeout(std::time::Duration::from_secs(20), async {
                tokio::select! {
                    event = events.recv() => panic!("{message} requested a second ACP launch: {:?}", event.map(|event| event.type_)),
                    done = completion => done,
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
            let used = diagnostics.map(|info| info.context.total.get());
            assert_eq!(used, expected_context, "{message}");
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
                (80.0, 5.0, 3.0, 20.0, Some(1)),
                (0.0, 0.0, 0.0, 0.0, Some(0)),
                (0.0, 0.0, 0.0, 0.0, Some(0)),
                (0.0, 0.0, 0.0, 0.0, Some(0)),
                (0.0, 0.0, 0.0, 0.0, Some(0))
            ]
        );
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
}
