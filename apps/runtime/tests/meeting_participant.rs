#[test]
fn participant_controls_are_location_bound_locally_and_workspace_only_remotely() {
    let dispatcher = ycoding_runtime::standard().unwrap();
    let wired = dispatcher.wired();
    for name in [
        "meeting.capabilities",
        "meeting.start",
        "meeting.join",
        "meeting.snapshot",
        "meeting.control",
        "meeting.prompt",
        "meeting.speak",
        "meeting.leave",
        "meeting.intelligence",
        "meeting.list",
        "meeting.rename",
        "meeting.review",
        "meeting.revise",
    ] {
        assert!(wired.contains(&name), "{name} must reach the runtime");
        let operation = dispatcher
            .descriptor(dispatcher.operation_id(name).unwrap())
            .unwrap();
        assert_eq!(operation.scope, v5::ScopeKind::Location as i32);
        assert!(
            operation
                .roles
                .contains(&(v5::PeerRole::LocalClient as i32))
        );
        for role in [v5::PeerRole::RemoteClient, v5::PeerRole::Relay] {
            assert!(operation.roles.contains(&(role as i32)));
            assert_eq!(
                operation
                    .role_scopes
                    .iter()
                    .find(|v| v.role == role as i32)
                    .unwrap()
                    .scopes,
                [v5::ScopeKind::Workspace as i32]
            );
        }
    }
}

#[path = "support/production_owner.rs"]
mod production_owner;
mod support;

use prost::{Message, Name};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use support::{text, units, wire::location_scope};
use ycoding_core::{
    exec,
    resources::{catalog::models_dev, config},
    ycoding_schema::{JsonValue, parse_json, session, session_message, stringify_json},
    ycoding_store::{Metadata, Options, Store},
};
use ycoding_protocol::{connection::Budgets, decode_strict, v5};
use ycoding_runtime::{
    Core, Environment, Identity, LocalAuth, Production, Services, Settled, Subscriptions,
    connector::{Credential, Enrolled, Peer},
    standard,
};

async fn invoke<Q: Message, R: Message + Name + Default>(
    env: &Arc<Environment>,
    name: &str,
    scope: v5::Scope,
    input: Q,
) -> R {
    let dispatcher = standard().unwrap();
    let remote =
        name == "workspace.list" || matches!(scope.target, Some(v5::scope::Target::Workspace(_)));
    let request = v5::Request {
        scope,
        request_id: "fixture".into(),
        operation_id: dispatcher.operation_id(name).unwrap(),
        payload: input.encode_to_vec(),
    };
    let settled = if remote {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let peer = Peer::authenticate(
            &Enrolled::new("https://relay.invalid", "test-device".into()).unwrap(),
            &Credential::new(
                "fixture".into(),
                now + 60000,
                "https://relay.invalid".into(),
                "test-device".into(),
            ),
            now,
        )
        .unwrap();
        dispatcher
            .invoke_remote(env.clone(), "web".into(), &peer, request)
            .await
    } else {
        dispatcher
            .invoke(env.clone(), "native".into(), request)
            .await
    };
    let Some(Settled::Result(result)) = settled else {
        panic!("missing settlement for {name}")
    };
    let payload = match result.outcome.unwrap() {
        v5::result::Outcome::Success(value) | v5::result::Outcome::Error(value) => value,
        _ => panic!("unexpected settlement"),
    };
    assert_eq!(
        payload.type_name,
        R::full_name(),
        "{name}: {:?}",
        v5::InvalidRequestError::decode(payload.payload.as_slice())
    );
    decode_strict(&payload.payload).unwrap()
}

async fn advertised_workspace(env: &Arc<Environment>, path: &str) -> v5::Scope {
    exec::timeout(Duration::from_secs(5), async {
        loop {
            let workspaces: v5::WorkspaceListResult = invoke(
                env,
                "workspace.list",
                support::machine(),
                v5::WorkspaceListRequest::default(),
            )
            .await;
            if let Some(workspace) = workspaces
                .data
                .items
                .into_iter()
                .find(|w| units(&w.directory) == path)
            {
                return v5::Scope {
                    target: Some(v5::scope::Target::Workspace(units(&workspace.id))),
                };
            }
            exec::yield_now().await;
        }
    })
    .await
    .expect("Meeting workspace was not advertised")
}

#[test]
fn owner_prompt_is_admitted_once_at_its_location_and_stays_private_after_leave() {
    production_owner::run(|host| {
        Box::pin(async move {
            exec::timeout(Duration::from_secs(60), flow(host))
                .await
                .unwrap()
        })
    });
}

fn tool_result<'a>(request: &'a JsonValue, id: &str) -> &'a str {
    let JsonValue::Object(request) = request else {
        panic!("expected chat request")
    };
    let Some(JsonValue::Array(messages)) = request.get(&"messages".into()) else {
        panic!("expected chat messages")
    };
    let mut results = messages.iter().filter_map(|message| {
        let JsonValue::Object(message) = message else {
            return None;
        };
        if message.get(&"role".into()) != Some(&JsonValue::String("tool".into()))
            || message.get(&"tool_call_id".into()) != Some(&JsonValue::String(id.into()))
        {
            return None;
        }
        let Some(JsonValue::String(content)) = message.get(&"content".into()) else {
            panic!("expected a text result for {id}")
        };
        content.as_str()
    });
    let value = results.next().expect("missing tool result");
    assert!(results.next().is_none(), "duplicate tool result for {id}");
    value
}

fn assert_keeps_sent(before: &JsonValue, after: &JsonValue) {
    let (JsonValue::Object(before), JsonValue::Object(after)) = (before, after) else {
        panic!("expected chat requests")
    };
    for key in ["tools", "prompt_cache_key"] {
        assert_eq!(before.get(&key.into()), after.get(&key.into()), "{key}");
    }
    let (Some(JsonValue::Array(sent)), Some(JsonValue::Array(next))) = (
        before.get(&"messages".into()),
        after.get(&"messages".into()),
    ) else {
        panic!("expected chat messages")
    };
    assert!(next.len() > sent.len());
    assert_eq!(&next[..sent.len()], sent.as_slice());
}

async fn flow(host: &production_owner::Host) {
    let listener = compio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (seen, requests) = async_channel::bounded(4);
    let (resume, gate) = async_channel::bounded(1);
    let (stop, stopped) = futures_channel::oneshot::channel();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = calls.clone();
    let router=axum::Router::new().route("/chat/completions",axum::routing::post(move |uri: axum::http::Uri,headers:axum::http::HeaderMap,body:axum::body::Bytes|{
        let seen=seen.clone();
        let gate=gate.clone();
        let n=count.fetch_add(1,std::sync::atomic::Ordering::SeqCst);
        async move{
            assert!(uri.query().is_none());
            assert_eq!(headers.get("authorization").unwrap(),"Bearer synthetic-engineering");
            let body=std::str::from_utf8(&body).unwrap();
            let value=parse_json(body).unwrap();
            let body=stringify_json(&value);
            assert!(body.contains("\"model\":\"engineering-test\"") && body.contains("Inspect the permitted file"));
            assert!(!body.contains("synthetic-voice"));
            seen.try_send(value).unwrap();
            let response=match n {
                0=>{gate.recv().await.unwrap();r#"{"id":"r1","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"read1","type":"function","function":{"name":"read","arguments":"{\"path\":\"allowed.txt\"}"}}]},"finish_reason":"tool_calls"}]}"#},
                1=>r#"{"id":"r2","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"deny1","type":"function","function":{"name":"write","arguments":"{\"path\":\"denied.txt\",\"content\":\"not authorized\"}"}}]},"finish_reason":"tool_calls"}]}"#,
                2=>r#"{"id":"r3","choices":[{"index":0,"delta":{"content":"Private engineering result"},"finish_reason":"stop"}]}"#,
                _=>panic!("unexpected model call"),
            };
            axum::http::Response::builder().header("content-type","text/event-stream").body(axum::body::Body::from(format!("data: {response}\n\ndata: [DONE]\n\n"))).unwrap()
        }
    }));
    let (attempt, attempts) = async_channel::bounded(4);
    let lookup = attempt.clone();
    let bots = axum::routing::get(move |uri: http::Uri, headers: http::HeaderMap| {
        let lookup = lookup.clone();
        async move {
            assert!(headers["authorization"] == "Token synthetic-bot");
            let key = uri
                .query()
                .unwrap()
                .strip_prefix("deduplication_key=")
                .unwrap();
            lookup.try_send(("lookup", key.to_owned())).unwrap();
            r#"{"next":null,"results":[]}"#
        }
    });
    let bots = bots.post(move |uri: http::Uri, headers: http::HeaderMap, body: axum::body::Bytes| {
        let attempt = attempt.clone();
        async move {
            assert!(uri.query().is_none() && headers["authorization"] == "Token synthetic-bot");
            let JsonValue::Object(bot) = parse_json(std::str::from_utf8(&body).unwrap()).unwrap() else {
                panic!("expected bot")
            };
            assert_eq!(bot.get(&"bot_name".into()),Some(&JsonValue::String("YCoding AI (bot)".into())));
            assert_eq!(bot.get(&"meeting_url".into()),Some(&JsonValue::String("https://meet.google.com/abc-defg-hij".into())));
            let JsonValue::String(id) = bot.get(&"deduplication_key".into()).unwrap() else {
                panic!("expected key")
            };
            let id = id.as_str().unwrap();
            attempt.try_send(("create", id.to_owned())).unwrap();
            let denied = format!(r#"{{"id":"bot_fixture","state":"fatal_error","events":[{{"type":"could_not_join","sub_type":"meeting_join_request_denied"}}],"meeting_url":"https://meet.google.com/abc-defg-hij","deduplication_key":"{id}"}}"#);
            (http::StatusCode::CREATED,denied)
        }
    });
    let router = router.route("/api/v1/bots", bots);
    let server = exec::spawn_local(async move {
        cyper_axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
            .unwrap()
    });
    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "meeting-owner-{}",
        ycoding_core::meeting::store::uuid().unwrap()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let roots = config::Roots::development(&root).unwrap();
    roots.initialize().unwrap();
    let directory = root.join("project");
    std::fs::create_dir_all(&directory).unwrap();
    let directory = directory.canonicalize().unwrap();
    let configured_path = root.join("configured");
    std::fs::create_dir(&configured_path).unwrap();
    {
        let home = ycoding_core::meeting::discovery::directory(
            &configured_path,
            Some(&roots.data),
            &roots.os_home,
        )
        .unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let file = home.join("meetings.redb");
        exec::spawn_blocking(move || {
            use ycoding_core::ycoding_store::meeting;
            let db = meeting::initialize(file, Metadata::new([8; 16], 1)).unwrap();
            db.submit(|tx| {
                meeting::create_meeting(tx, &parse_json(r#"{"id":"historical","title":"Past sync","engineeringSessionID":"ses_past","sessionID":"ses_notes"}"#).unwrap(), &ycoding_core::meeting::store::now())?;
                for row in [
                    r#"{"id":"legacy","meetingID":"historical","sequence":1,"source":"remote","speakerID":"remote","startMs":10,"endMs":40,"rawText":"Before","text":"Edited","state":"final","model":"gemini-4-live-translate","createdAt":"2026-01-01T00:00:00.000Z"}"#,
                    r#"{"id":"paired","meetingID":"historical","sequence":2,"source":"remote","speakerID":"remote","startMs":50,"endMs":80,"rawText":"Hello","text":"Corrected","state":"final","model":"gemini-4-live-translate","createdAt":"2026-01-01T00:00:00.000Z","originalText":"สวัสดี","translatedText":"Hello","targetLanguage":"en","provider":"google"}"#,
                ] {
                    meeting::put_segment(tx, &parse_json(row).unwrap())?;
                }
                Ok(())
            }).unwrap().wait().unwrap();
            db.shutdown().unwrap();
        }).await.unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let settings = format!(
            r#"{{"attendeeUrl":"{endpoint}","callbackUrl":"wss://audio.example.test/meet","callbackPort":{port},"liveProvider":"google","liveModel":"gemini-4-live","liveProfile":"test","voice":"Kore"}}"#
        );
        for (name, data) in [
            ("participant.json", settings.as_str()),
            ("attendee.token", "synthetic-bot"),
        ] {
            let path = home.join(name);
            std::fs::write(&path, data).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            }
        }
    }
    std::fs::write(directory.join("allowed.txt"), "permitted-evidence-2026").unwrap();
    std::fs::write(roots.config.join("ycoding.json"),format!(r#"{{"efficiency":{{"prediction":"off"}},"model":{{"providerID":"openai","model":"engineering-test"}},"providers":{{"openai":{{"settings":{{"baseURL":"{endpoint}"}}}}}},"meeting":{{"enable":true,"provider":"google","google":{{"profile":"test"}}}},"agents":{{"god":{{"permissions":[{{"action":"read","resource":"*","effect":"allow"}},{{"action":"edit","resource":"*","effect":"deny"}}]}}}}}}"#)).unwrap();
    let client = host.retain(
        Store::initialize(
            root.join("store.redb"),
            Options::core(),
            ycoding_core::ycoding_store::native::catalog(
                ycoding_core::ycoding_store::native::DatabaseKind::Core,
            ),
            Metadata::new([7; 16], 1),
        )
        .unwrap(),
        Some(&root),
    );
    let core=Core::production(&host.owner,client,Production{analytics:roots.data.join("analytics"),configuration:config::LoadOptions{directory:directory.clone(),roots:roots.clone(),project:true,file:None,content:None,env:BTreeMap::from([("OPENAI_API_KEY".into(),"synthetic-engineering".into()),("XDG_DATA_HOME".into(),roots.data.to_str().unwrap().into())])},catalog:models_dev::Options{source:"https://models.invalid".into(),cache:roots.cache.join("models.json"),file:None,bundled:Some(parse_json(r#"{"openai":{"id":"openai","name":"Fixture","env":["OPENAI_API_KEY"],"npm":"@ai-sdk/openai-compatible","models":{"engineering-test":{"id":"engineering-test","name":"Engineering","release_date":"2026-01-01","attachment":false,"reasoning":false,"tool_call":true,"limit":{"context":128000,"output":8192}}}}}"#).unwrap()),fetch:false,user_agent:"meeting-test".into()},steer:None,ripgrep:"rg".into(),meeting:true}).await.unwrap();
    let env = Arc::new(Environment {
        services: Services {
            identity: Identity {
                version: "test".into(),
                pid: std::process::id() as u64,
                source_epoch: "fixture".into(),
            },
            auth: LocalAuth::disabled(),
            cors: vec![],
            budgets: Budgets::default(),
            core: Some(core.clone()),
        },
        urls: vec![],
        subscriptions: Subscriptions::default(),
        uploads: Default::default(),
    });
    let path = directory.to_str().unwrap();
    let scope = location_scope(path);
    let query = support::wire::query(path, None);
    let caps: v5::MeetingCapabilities = invoke(
        &env,
        "meeting.capabilities",
        scope.clone(),
        v5::MeetingCapabilitiesRequest {
            query: query.clone(),
            include_voice_routes: None,
        },
    )
    .await;
    assert!(caps.voice_routes.is_none());
    assert!(caps.enabled && caps.configured && caps.setup_issue.is_none());
    let start = v5::MeetingStartRequest {
        query: query.clone(),
        request_id: text("one"),
        title: Some(text("Private design")),
        live_provider: Some(text("google")),
        live_model: Some(text("synthetic-voice")),
        engineering_model: Some(v5::ModelRef {
            id: text("engineering-test"),
            provider_id: text("openai"),
            ..Default::default()
        }),
        ..Default::default()
    };
    let created: v5::MeetingSnapshot =
        invoke(&env, "meeting.start", scope.clone(), start.clone()).await;
    let again: v5::MeetingSnapshot = invoke(&env, "meeting.start", scope.clone(), start).await;
    assert_eq!(created, again);
    assert_eq!(units(&created.phase), "ready");
    assert_eq!(units(&created.mode), "when-addressed");
    assert!(!created.speaking_enabled);
    let meeting = created.meeting_id.unwrap();
    let session = created.session_id.unwrap();
    let id = session::Id::new(units(&session)).unwrap();
    let info = core.sessions.get_async(&id).await.unwrap().unwrap();
    assert_eq!(info.location.directory.as_lossless().as_str(), Some(path));
    assert!(info.parent_id.is_none());
    assert_ne!(
        info.agent.as_ref().and_then(|s| s.as_str()),
        Some("meeting-intelligence")
    );
    let _: v5::SessionSwitchAgentResult = invoke(
        &env,
        "session.switchAgent",
        support::session_scope(&units(&session)),
        v5::SessionSwitchAgentRequest {
            params: v5::SessionSwitchAgentRequestParams {
                session_id: session.clone(),
            },
            payload: v5::SessionSwitchAgentRequestPayload { agent: text("god") },
        },
    )
    .await;
    let selected = core.sessions.get_async(&id).await.unwrap().unwrap();
    assert_eq!(
        selected.agent.as_ref().and_then(|agent| agent.as_str()),
        Some("god")
    );
    let join = v5::MeetingJoinRequest {
        query: query.clone(),
        meeting_id: meeting.clone(),
        request_id: text("join"),
        meet: text("abc-defg-hij"),
        speaking_enabled: false,
        mode: None,
        source: None,
        include_mic: None,
    };
    let _: v5::InvalidRequestError = invoke(
        &env,
        "meeting.join",
        scope.clone(),
        v5::MeetingJoinRequest {
            meet: text("https://invalid.test/abc-defg-hij"),
            ..join.clone()
        },
    )
    .await;
    let _: v5::ServiceUnavailableError =
        invoke(&env, "meeting.join", scope.clone(), join.clone()).await;
    assert!(attempts.is_empty());
    assert!(requests.is_empty());
    let remote = advertised_workspace(&env, path).await;
    let connected: v5::MeetingSnapshot = invoke(
        &env,
        "meeting.snapshot",
        remote.clone(),
        v5::MeetingSnapshotRequest {
            query: Default::default(),
            meeting_id: Some(meeting.clone()),
            include_transcript_channels: None,
        },
    )
    .await;
    assert_eq!(connected.session_id, Some(session));
    let _: v5::UnauthorizedError = invoke(
        &env,
        "meeting.start",
        remote.clone(),
        v5::MeetingStartRequest {
            query: query.clone(),
            request_id: text("attempted-placement"),
            ..Default::default()
        },
    )
    .await;
    let _: v5::InvalidRequestError = invoke(
        &env,
        "meeting.control",
        remote.clone(),
        v5::MeetingControlRequest {
            query: Default::default(),
            meeting_id: meeting.clone(),
            request_id: text("bad-mode"),
            action: text("mode"),
            mode: Some(text("always-on")),
            ..Default::default()
        },
    )
    .await;
    let _: v5::ConflictError = invoke(
        &env,
        "meeting.speak",
        remote.clone(),
        v5::MeetingSpeakRequest {
            query: Default::default(),
            meeting_id: meeting.clone(),
            request_id: text("unreviewed"),
            text: text("Not reviewed"),
            reviewed: false,
        },
    )
    .await;
    assert!(requests.is_empty());
    let prompt = v5::MeetingPromptRequest {
        query: Default::default(),
        meeting_id: meeting.clone(),
        request_id: text("task"),
        text: text("Inspect the permitted file"),
        include_transcript: Some(false),
    };
    let _: v5::MeetingSnapshot =
        invoke(&env, "meeting.prompt", remote.clone(), prompt.clone()).await;
    let opening = requests.recv().await.unwrap();
    let JsonValue::Object(first) = &opening else {
        panic!("expected chat request")
    };
    let first = stringify_json(first.get(&"tools".into()).unwrap());
    for tool in ["read", "skill", "subagent"] {
        assert!(
            first.contains(&format!("\"name\":\"{tool}\"")),
            "missing {tool}"
        )
    }
    assert!(!first.contains("\"name\":\"write\""));
    let left: v5::MeetingSnapshot = invoke(
        &env,
        "meeting.leave",
        remote.clone(),
        v5::MeetingLeaveRequest {
            query: Default::default(),
            meeting_id: meeting.clone(),
            request_id: text("leave"),
        },
    )
    .await;
    assert_eq!(units(&left.phase), "left");
    resume.send(()).await.unwrap();
    let second = requests.recv().await.unwrap();
    assert!(tool_result(&second, "read1").contains("permitted-evidence-2026"));
    let third = requests.recv().await.unwrap();
    assert_keeps_sent(&opening, &second);
    assert_keeps_sent(&second, &third);
    assert_eq!(
        parse_json(tool_result(&third, "deny1")).unwrap(),
        parse_json(r#"{"error":{"type":"tool.unknown","message":"Unknown tool: write"},"structured":{},"content":[]}"#).unwrap()
    );
    core.execution.await_idle(&id).await;
    let _: v5::MeetingSnapshot = invoke(&env, "meeting.prompt", remote.clone(), prompt).await;
    core.execution.await_idle(&id).await;
    let notes: v5::MeetingIntelligence = invoke(
        &env,
        "meeting.intelligence",
        remote.clone(),
        v5::MeetingIntelligenceRequest {
            query: Default::default(),
            meeting_id: meeting,
            include_transcript_channels: None,
        },
    )
    .await;
    assert!(notes.segments.is_empty() && notes.summary.is_none());
    assert!(!directory.join("denied.txt").exists());
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
    let messages = core.sessions.context(&id).unwrap();
    assert_eq!(
        messages
            .iter()
            .filter(|message| matches!(message, session_message::Info::User(_)))
            .count(),
        1
    );
    assert!(messages.iter().any(|message|matches!(message,session_message::Info::Assistant(a) if a.content.iter().any(|part| matches!(part,session_message::AssistantContent::Text(t) if t.text.as_str()==Some("Private engineering result"))))));
    use ycoding_core::ycoding_schema::{
        DomainEncode,
        credential::{Key, Value},
    };
    let key = ycoding_core::ycoding_store::resources::Secret::new(
        Value::Key(Key {
            key: "synthetic-live".into(),
            metadata: None,
        })
        .encode(),
    )
    .unwrap();
    core.credentials
        .create(
            "cred_voice".into(),
            "google".into(),
            Some("test".into()),
            key,
            1,
        )
        .await
        .unwrap();
    let path = configured_path.to_str().unwrap();
    let query = support::wire::query(path, None);
    let scope = location_scope(path);
    let opened: v5::WorkspaceOpenResult = invoke(
        &env,
        "workspace.open",
        support::machine(),
        v5::WorkspaceOpenRequest {
            payload: v5::WorkspaceOpenRequestPayload {
                directory: Some(text(path)),
                ..Default::default()
            },
        },
    )
    .await;
    assert_eq!(units(&opened.data.workspace.directory), path);
    let other_workspace = remote;
    let remote = advertised_workspace(&env, path).await;
    assert_ne!(remote, other_workspace);
    for opt_in in [None, Some(false), Some(true)] {
        let history: v5::MeetingIntelligence = invoke(
            &env,
            "meeting.intelligence",
            scope.clone(),
            v5::MeetingIntelligenceRequest {
                query: query.clone(),
                meeting_id: text("historical"),
                include_transcript_channels: opt_in,
            },
        )
        .await;
        assert_eq!(history.segments.len(), 2);
        let legacy = &history.segments[0];
        assert_eq!(units(&legacy.text), "Edited");
        assert!(legacy.original_text.is_none() && legacy.translated_text.is_none());
        assert!(legacy.provider.is_none() && legacy.target_language.is_none());
        let opted = opt_in == Some(true);
        assert_eq!(legacy.model, opted.then(|| text("gemini-4-live-translate")));
        let paired = &history.segments[1];
        assert_eq!(units(&paired.id), "paired");
        assert_eq!(units(&paired.text), "Corrected");
        assert_eq!((paired.start_ms, paired.end_ms), (Some(50), Some(80)));
        assert_eq!(paired.original_text, opted.then(|| text("สวัสดี")));
        assert_eq!(paired.translated_text, opted.then(|| text("Hello")));
        assert_eq!(paired.target_language, opted.then(|| text("en")));
        assert_eq!(paired.provider, opted.then(|| text("google")));
        assert_eq!(paired.model, opted.then(|| text("gemini-4-live-translate")));
    }
    let remote_start = v5::MeetingStartRequest {
        query: Default::default(),
        request_id: text("configured"),
        capture_source: Some(text("meet-tab")),
        ..Default::default()
    };
    for invalid in [
        v5::MeetingStartRequest {
            capture_source: Some(text("window")),
            ..remote_start.clone()
        },
        v5::MeetingStartRequest {
            capture_source: None,
            include_mic: Some(true),
            ..remote_start.clone()
        },
    ] {
        let _: v5::InvalidRequestError =
            invoke(&env, "meeting.start", remote.clone(), invalid).await;
    }
    let ready: v5::MeetingSnapshot =
        invoke(&env, "meeting.start", remote.clone(), remote_start.clone()).await;
    let again: v5::MeetingSnapshot =
        invoke(&env, "meeting.start", remote.clone(), remote_start).await;
    assert_eq!(again, ready);
    assert_eq!(ready.capture_state, Some(text("pending")));
    assert_eq!(ready.source, Some(text("meet-tab")));
    assert_eq!(ready.include_mic, Some(false));
    let capture = v5::MeetingControlRequest {
        query: Default::default(),
        meeting_id: ready.meeting_id.clone().unwrap(),
        request_id: text("switch"),
        action: text("capture"),
        mode: None,
        capture_source: Some(text("meet-tab")),
        include_mic: Some(true),
    };
    for invalid in [
        v5::MeetingControlRequest {
            action: text("retry"),
            ..capture.clone()
        },
        v5::MeetingControlRequest {
            mode: Some(text("listen")),
            ..capture.clone()
        },
        v5::MeetingControlRequest {
            capture_source: None,
            ..capture.clone()
        },
        v5::MeetingControlRequest {
            action: text("confirm"),
            ..capture.clone()
        },
    ] {
        let _: v5::InvalidRequestError =
            invoke(&env, "meeting.control", remote.clone(), invalid).await;
    }
    let changed: v5::MeetingSnapshot =
        invoke(&env, "meeting.control", remote.clone(), capture.clone()).await;
    let replay: v5::MeetingSnapshot =
        invoke(&env, "meeting.control", remote.clone(), capture).await;
    assert_eq!(replay, changed);
    assert_eq!(changed.capture_state, Some(text("pending")));
    assert_eq!(changed.meeting_id, ready.meeting_id);
    assert_eq!(changed.session_id, ready.session_id);
    assert_eq!(changed.include_mic, Some(true));
    let _: v5::ConflictError = invoke(
        &env,
        "meeting.join",
        other_workspace,
        v5::MeetingJoinRequest {
            query: Default::default(),
            meeting_id: ready.meeting_id.clone().unwrap(),
            ..join.clone()
        },
    )
    .await;
    let remote_read: v5::MeetingSnapshot = invoke(
        &env,
        "meeting.snapshot",
        remote,
        v5::MeetingSnapshotRequest {
            query: Default::default(),
            meeting_id: ready.meeting_id.clone(),
            include_transcript_channels: None,
        },
    )
    .await;
    assert_eq!(remote_read.meeting_id, ready.meeting_id);
    assert_eq!(remote_read.session_id, ready.session_id);
    assert_eq!(remote_read.capture_state, Some(text("pending")));
    assert_eq!(remote_read.include_mic, Some(true));
    assert!(!units(remote_read.reason.as_ref().unwrap()).contains("127.0.0.1"));
    assert_eq!(units(&ready.phase), "ready");
    assert!(!ready.speaking_enabled && attempts.is_empty());
    let meeting = ready.meeting_id.unwrap();
    let join = v5::MeetingJoinRequest {
        query: query.clone(),
        meeting_id: meeting.clone(),
        ..join
    };
    let joining: v5::MeetingSnapshot =
        invoke(&env, "meeting.join", scope.clone(), join.clone()).await;
    assert_eq!(units(&joining.phase), "joining");
    assert_eq!(joining.meeting_id, Some(meeting.clone()));
    assert_eq!(joining.session_id, ready.session_id);
    assert!(joining.capture_state.is_none());
    assert!(joining.source.is_none() && joining.include_mic.is_none());
    assert_eq!(units(&joining.mode), "when-addressed");
    assert!(!joining.speaking_enabled && !joining.speaking);
    let repeated: v5::MeetingSnapshot =
        invoke(&env, "meeting.join", scope.clone(), join.clone()).await;
    assert_eq!(repeated.meeting_id, Some(meeting.clone()));
    loop {
        let state: v5::MeetingSnapshot = invoke(
            &env,
            "meeting.snapshot",
            scope.clone(),
            v5::MeetingSnapshotRequest {
                query: query.clone(),
                meeting_id: Some(meeting.clone()),
                include_transcript_channels: Some(true),
            },
        )
        .await;
        if units(&state.phase) != "joining" {
            assert_eq!(units(&state.phase), "denied");
            assert!(!state.speaking && !state.speaking_enabled);
            break;
        }
        exec::yield_now().await;
    }
    for action in ["lookup", "create"] {
        assert_eq!(attempts.try_recv().unwrap(), (action, units(&meeting)));
    }
    let _: v5::ConflictError = invoke(
        &env,
        "meeting.join",
        scope,
        v5::MeetingJoinRequest {
            request_id: text("retry"),
            ..join
        },
    )
    .await;
    core.shutdown().await.unwrap();
    stop.send(()).unwrap();
    server.await.unwrap();
    assert!(attempts.is_empty() && requests.is_empty());
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
}

#[test]
fn default_runtime_lazily_initializes_meeting_and_reloads_meeting_config_without_restart() {
    const CHILD: &str = "YCODING_TEST_LAZY_MEETING_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "default_runtime_lazily_initializes_meeting_and_reloads_meeting_config_without_restart",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("test result: ok. 1 passed;"));
        return;
    }
    production_owner::run(|host| {
        Box::pin(async move {
            exec::timeout(Duration::from_secs(60), lazy_flow(host))
                .await
                .unwrap()
        })
    });
}

async fn lazy_flow(host: &production_owner::Host) {
    let listener = compio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (attempt, attempts) = async_channel::bounded(8);
    let (stop, stopped) = futures_channel::oneshot::channel();
    let lookup = attempt.clone();
    let bots = axum::routing::get(move |headers: axum::http::HeaderMap, uri: http::Uri| {
        let lookup = lookup.clone();
        async move {
            assert_eq!(headers.get("authorization").unwrap(), "Token synthetic-bot");
            let id = uri
                .query()
                .unwrap_or("")
                .split('&')
                .filter_map(|pair| pair.split_once('='))
                .find_map(|(k, v)| (k == "deduplication_key").then(|| v.to_owned()))
                .unwrap();
            lookup.try_send(("lookup", id)).unwrap();
            r#"{"next":null,"results":[]}"#
        }
    })
    .post(move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
        let attempt = attempt.clone();
        async move {
            assert_eq!(headers.get("authorization").unwrap(), "Token synthetic-bot");
            let JsonValue::Object(bot) = parse_json(std::str::from_utf8(&body).unwrap()).unwrap() else {
                panic!("expected bot request")
            };
            let JsonValue::String(id) = bot.get(&"deduplication_key".into()).unwrap() else {
                panic!("expected key")
            };
            let id = id.as_str().unwrap();
            attempt.try_send(("create", id.to_owned())).unwrap();
            let denied = format!(r#"{{"id":"bot_lazy","state":"fatal_error","events":[{{"type":"could_not_join","sub_type":"meeting_join_request_denied"}}],"meeting_url":"https://meet.google.com/abc-defg-hij","deduplication_key":"{id}"}}"#);
            (http::StatusCode::CREATED, denied)
        }
    });
    let router = axum::Router::new().route("/api/v1/bots", bots);
    let server = exec::spawn_local(async move {
        cyper_axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
            .unwrap()
    });
    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "meeting-lazy-{}",
        ycoding_core::meeting::store::uuid().unwrap()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let roots = config::Roots::development(&root).unwrap();
    roots.initialize().unwrap();
    let directory = root.join("project");
    std::fs::create_dir_all(&directory).unwrap();
    let directory = directory.canonicalize().unwrap();
    let meeting_dir =
        ycoding_core::meeting::discovery::directory(&directory, Some(&roots.data), &roots.os_home)
            .unwrap();
    std::fs::write(
        roots.config.join("ycoding.json"),
        format!(
            r#"{{"efficiency":{{"prediction":"off"}},"model":{{"providerID":"openai","model":"engineering-test"}},"providers":{{"openai":{{"settings":{{"baseURL":"{endpoint}"}}}}}},"voice":{{"enabled":true,"assistant":{{"provider":"openai_live","profile":"old"}},"interpreter":{{"provider":"gemini_live"}},"meeting":{{"profile":"old"}},"enable":true,"provider":"openai","openai":{{"profile":"voice-key"}}}}}}"#
        ),
    )
    .unwrap();
    let client = host.retain(
        Store::initialize(
            root.join("store.redb"),
            Options::core(),
            ycoding_core::ycoding_store::native::catalog(
                ycoding_core::ycoding_store::native::DatabaseKind::Core,
            ),
            Metadata::new([8; 16], 1),
        )
        .unwrap(),
        Some(&root),
    );
    let core = Core::production(
        &host.owner,
        client,
        Production {
            analytics: roots.data.join("analytics"),
            configuration: config::LoadOptions {
                directory: directory.clone(),
                roots: roots.clone(),
                project: true,
                file: None,
                content: None,
                env: BTreeMap::from([
                    ("OPENAI_API_KEY".into(), "synthetic-engineering".into()),
                    ("XDG_DATA_HOME".into(), roots.data.to_str().unwrap().into()),
                ]),
            },
            catalog: models_dev::Options {
                source: "https://models.invalid".into(),
                cache: roots.cache.join("models.json"),
                file: None,
                bundled: Some(
                    parse_json(
                        r#"{"openai":{"id":"openai","name":"Fixture","env":["OPENAI_API_KEY"],"npm":"@ai-sdk/openai-compatible","models":{"engineering-test":{"id":"engineering-test","name":"Engineering","release_date":"2026-01-01","attachment":false,"reasoning":false,"tool_call":true,"limit":{"context":128000,"output":8192}}}}}"#,
                    )
                    .unwrap(),
                ),
                fetch: false,
                user_agent: "meeting-lazy-test".into(),
            },
            steer: None,
            ripgrep: "rg".into(),
            meeting: false,
        },
    )
    .await
    .unwrap();
    let env = Arc::new(Environment {
        services: Services {
            identity: Identity {
                version: "test".into(),
                pid: std::process::id() as u64,
                source_epoch: "fixture".into(),
            },
            auth: LocalAuth::disabled(),
            cors: vec![],
            budgets: Budgets::default(),
            core: Some(core.clone()),
        },
        urls: vec![],
        subscriptions: Subscriptions::default(),
        uploads: Default::default(),
    });
    let path = directory.to_str().unwrap();
    let scope = location_scope(path);
    let query = support::wire::query(path, None);

    let caps: v5::MeetingCapabilities = invoke(
        &env,
        "meeting.capabilities",
        scope.clone(),
        v5::MeetingCapabilitiesRequest {
            query: query.clone(),
            include_voice_routes: None,
        },
    )
    .await;
    assert!(caps.voice_routes.is_none());
    assert!(
        !caps.enabled && !caps.configured,
        "Meeting is off until meeting.enable is set"
    );
    assert_eq!(
        caps.setup_issue.as_ref().map(units).as_deref(),
        Some(
            "Meeting capture is off. Set meeting.enable to true and meeting.google.profile to an API-key profile in ycoding.json."
        )
    );
    assert_eq!(caps.voice_enabled, Some(true));
    assert_eq!(caps.voice_configured, Some(true));
    assert_eq!(
        caps.voice_profile.as_ref().map(units).as_deref(),
        Some("voice-key")
    );
    assert!(caps.voice_setup_issue.is_none());
    let _: v5::ServiceUnavailableError = invoke(
        &env,
        "meeting.start",
        scope.clone(),
        v5::MeetingStartRequest {
            query: query.clone(),
            request_id: text("disabled-start"),
            ..Default::default()
        },
    )
    .await;
    assert!(
        !meeting_dir.exists(),
        "capabilities must not create Meeting directory or start runtime files"
    );

    let idle: v5::MeetingSnapshot = invoke(
        &env,
        "meeting.snapshot",
        scope.clone(),
        v5::MeetingSnapshotRequest {
            query: query.clone(),
            meeting_id: None,
            include_transcript_channels: None,
        },
    )
    .await;
    assert_eq!(units(&idle.phase), "idle");
    assert!(
        !meeting_dir.exists(),
        "idle snapshot must not create Meeting directory or start runtime files"
    );

    let location_services = core.locations.location(&path.into(), None).unwrap();
    assert!(
        location_services
            .agents
            .snapshot()
            .get(&"meeting-intelligence".into())
            .is_some(),
        "meeting-intelligence agent must be registered up front"
    );
    let empty_history = location_services
        .production
        .as_ref()
        .unwrap()
        .tools
        .materialize(&[])
        .invoke(
            "meeting_history",
            parse_json("{}").unwrap(),
            ycoding_core::tools::context::Context::new("ses_lazy_hist", "god", "msg_h1", "call_h1")
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(empty_history.error.is_none());
    assert_eq!(
        empty_history.output.unwrap().structured,
        parse_json("[]").unwrap()
    );
    assert!(
        !meeting_dir.exists(),
        "meeting_history on an unused Location must not create meetings.redb"
    );

    std::fs::create_dir_all(&meeting_dir).unwrap();
    let database =
        ycoding_core::meeting::store::MeetingDatabase::open(&meeting_dir.join("meetings.redb"))
            .unwrap();
    database
        .create_meeting("capture-running", "Tool meeting", "ses_capture")
        .await
        .unwrap();
    database.write(|tx| {
        use ycoding_core::ycoding_store::meeting;
        meeting::put_segment(tx, &parse_json(r#"{"id":"saved","meetingID":"capture-running","sequence":1,"source":"remote","speakerID":"remote","startMs":0,"endMs":900,"rawText":"Before loss","text":"Before loss","state":"final","model":"test","createdAt":"2026-01-01T00:00:00.000Z"}"#).unwrap())?;
        meeting::put_checkpoint(tx, &parse_json(r#"{"id":"recap","meetingID":"capture-running","throughSequence":1,"summary":"Saved recap","final":false,"createdAt":"2026-01-01T00:00:00.000Z","latencyMs":1}"#).unwrap())?;
        Ok(())
    }).await.unwrap();
    database.close().await.unwrap();
    let rename = v5::MeetingRenameRequest {
        query: query.clone(),
        meeting_id: text("capture-running"),
        request_id: text("rename-capture"),
        title: text("Renamed capture"),
    };
    let saved: v5::MeetingSummary =
        invoke(&env, "meeting.rename", scope.clone(), rename.clone()).await;
    let replay: v5::MeetingSummary = invoke(&env, "meeting.rename", scope.clone(), rename).await;
    assert_eq!(saved, replay);
    assert_eq!(units(&saved.title), "Renamed capture");
    assert!(saved.session_id.is_none());
    assert_eq!(saved.elapsed_ms, Some(900));
    let search = || {
        invoke::<_, v5::MeetingList>(
            &env,
            "meeting.list",
            scope.clone(),
            v5::MeetingListRequest {
                query: query.clone(),
                search: Some(text("renamed")),
                limit: Some(1),
            },
        )
    };
    let (first, second) = futures_util::join!(search(), search());
    assert_eq!(first, second);
    assert_eq!(first.meetings, vec![saved]);
    let snapshot_of = |meeting_id: Option<&str>| {
        invoke::<_, v5::MeetingSnapshot>(
            &env,
            "meeting.snapshot",
            scope.clone(),
            v5::MeetingSnapshotRequest {
                query: query.clone(),
                meeting_id: meeting_id.map(text),
                include_transcript_channels: None,
            },
        )
    };
    for wanted in [None, Some("capture-running")] {
        let running = snapshot_of(wanted).await;
        assert_eq!(
            units(running.meeting_id.as_ref().unwrap()),
            "capture-running"
        );
        assert_eq!(units(&running.phase), "reconnecting");
        assert_eq!(running.title, Some(text("Renamed capture")));
        assert!(running.live_provider.is_none());
    }
    assert!(!meeting_dir.join("bridge.json").exists());

    let write_config = |meeting: &str| {
        std::fs::write(
            roots.config.join("ycoding.json"),
            format!(
                r#"{{"efficiency":{{"prediction":"off"}},"model":{{"providerID":"openai","model":"engineering-test"}},"providers":{{"openai":{{"settings":{{"baseURL":"{endpoint}"}}}}}},"meeting":{meeting}}}"#
            ),
        )
        .unwrap();
    };
    write_config(r#"{"enable":true,"provider":"google"}"#);
    let unconfigured: v5::MeetingCapabilities = invoke(
        &env,
        "meeting.capabilities",
        scope.clone(),
        v5::MeetingCapabilitiesRequest {
            query: query.clone(),
            include_voice_routes: None,
        },
    )
    .await;
    assert!(unconfigured.enabled && !unconfigured.configured);
    assert_eq!(
        unconfigured.setup_issue.as_ref().map(units).as_deref(),
        Some(
            "meeting.google.profile is not set. Add a Google API-key profile in Integrations, then set meeting.google.profile in ycoding.json."
        )
    );
    write_config(r#"{"enable":true,"provider":"google","google":{"profile":"test"}}"#);

    let reloaded_caps: v5::MeetingCapabilities = invoke(
        &env,
        "meeting.capabilities",
        scope.clone(),
        v5::MeetingCapabilitiesRequest {
            query: query.clone(),
            include_voice_routes: None,
        },
    )
    .await;
    assert!(
        reloaded_caps.enabled && reloaded_caps.configured && reloaded_caps.setup_issue.is_none(),
        "capabilities must reflect newly written meeting config without restart"
    );
    assert_eq!(
        reloaded_caps
            .default_provider
            .as_ref()
            .map(units)
            .as_deref(),
        Some("google")
    );
    assert!(
        !meeting_dir.join("bridge.json").exists() && !meeting_dir.join("runtime.lock").exists(),
        "capabilities reload must still not boot MeetingService"
    );

    std::fs::create_dir_all(&meeting_dir).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let settings = format!(
        r#"{{"attendeeUrl":"{endpoint}","callbackUrl":"wss://audio.example.test/meet","callbackPort":{port},"liveProvider":"google","liveModel":"gemini-4-live","liveProfile":"test","voice":"Kore"}}"#
    );
    for (name, data) in [
        ("participant.json", settings.as_str()),
        ("attendee.token", "synthetic-bot"),
    ] {
        let file = meeting_dir.join(name);
        std::fs::write(&file, data).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    use ycoding_core::ycoding_schema::{
        DomainEncode,
        credential::{Key, Value},
    };
    let key = ycoding_core::ycoding_store::resources::Secret::new(
        Value::Key(Key {
            key: "synthetic-live".into(),
            metadata: None,
        })
        .encode(),
    )
    .unwrap();
    core.credentials
        .create(
            "cred_voice_lazy".into(),
            "google".into(),
            Some("test".into()),
            key,
            1,
        )
        .await
        .unwrap();

    let heard: v5::MeetingIntelligence = invoke(
        &env,
        "meeting.intelligence",
        scope.clone(),
        v5::MeetingIntelligenceRequest {
            query: query.clone(),
            meeting_id: text("capture-running"),
            include_transcript_channels: None,
        },
    )
    .await;
    assert_eq!(units(&heard.meeting_id), "capture-running");
    assert_eq!(heard.segments.len(), 1);
    assert_eq!(units(&heard.segments[0].text), "Before loss");
    assert_eq!(heard.summary, Some(text("Saved recap")));

    for request_id in ["stop-capture", "stop-capture"] {
        let stopped: v5::MeetingSnapshot = invoke(
            &env,
            "meeting.leave",
            scope.clone(),
            v5::MeetingLeaveRequest {
                query: query.clone(),
                meeting_id: text("capture-running"),
                request_id: text(request_id),
            },
        )
        .await;
        assert_eq!(units(&stopped.phase), "left");
    }
    let none: v5::MeetingSnapshot = invoke(
        &env,
        "meeting.snapshot",
        scope.clone(),
        v5::MeetingSnapshotRequest {
            query: query.clone(),
            meeting_id: None,
            include_transcript_channels: None,
        },
    )
    .await;
    assert_eq!(units(&none.phase), "idle");

    let recent = search().await.meetings;
    assert_eq!(recent.len(), 1);
    assert_eq!(units(&recent[0].status), "stopped");
    let reopened: v5::MeetingIntelligence = invoke(
        &env,
        "meeting.intelligence",
        scope.clone(),
        v5::MeetingIntelligenceRequest {
            query: query.clone(),
            meeting_id: recent[0].meeting_id.clone(),
            include_transcript_channels: None,
        },
    )
    .await;
    assert_eq!(reopened, heard);
    assert_eq!(units(&snapshot_of(None).await.phase), "idle");

    let started: v5::MeetingSnapshot = invoke(
        &env,
        "meeting.start",
        scope.clone(),
        v5::MeetingStartRequest {
            query: query.clone(),
            request_id: text("lazy-start"),
            title: Some(text("Lazy design sync")),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(units(&started.phase), "ready");
    assert!(meeting_dir.join("bridge.json").is_file());
    assert!(meeting_dir.join("meetings.redb").is_file());
    assert!(meeting_dir.join("runtime.lock").is_file());

    let unrelated = support::session_scope(&units(started.session_id.as_ref().unwrap()));
    let read_capture = v5::MeetingIntelligenceRequest {
        query: query.clone(),
        meeting_id: text("capture-running"),
        include_transcript_channels: Some(true),
    };
    let rename_capture = v5::MeetingRenameRequest {
        query: query.clone(),
        meeting_id: text("capture-running"),
        request_id: text("rename-after-stop"),
        title: text("Renamed after Stop"),
    };
    let denied: [v5::InvalidRequestError; 3] = [
        invoke(
            &env,
            "meeting.list",
            unrelated.clone(),
            v5::MeetingListRequest {
                query: query.clone(),
                search: Some(text("renamed")),
                limit: Some(1),
            },
        )
        .await,
        invoke(
            &env,
            "meeting.intelligence",
            unrelated.clone(),
            read_capture.clone(),
        )
        .await,
        invoke(
            &env,
            "meeting.rename",
            unrelated,
            v5::MeetingRenameRequest {
                title: text("Unauthorized change"),
                ..rename_capture.clone()
            },
        )
        .await,
    ];
    for refusal in denied {
        assert_eq!(units(&refusal.message), "request has no Location scope");
    }
    assert_eq!(search().await.meetings, recent);
    let renamed: v5::MeetingSummary = invoke(
        &env,
        "meeting.rename",
        scope.clone(),
        rename_capture.clone(),
    )
    .await;
    let replayed: v5::MeetingSummary =
        invoke(&env, "meeting.rename", scope.clone(), rename_capture).await;
    assert_eq!(renamed, replayed);
    assert_eq!(units(&renamed.title), "Renamed after Stop");
    assert_eq!(units(&renamed.status), "stopped");
    assert_eq!(search().await.meetings, vec![renamed]);
    let notes: v5::MeetingIntelligence =
        invoke(&env, "meeting.intelligence", scope.clone(), read_capture).await;
    assert_eq!(notes.summary, heard.summary);
    assert_eq!(notes.segments.len(), 1);
    assert_eq!(notes.segments[0].text, heard.segments[0].text);
    assert_eq!(snapshot_of(None).await.meeting_id, started.meeting_id);

    let listed_history = location_services
        .production
        .as_ref()
        .unwrap()
        .tools
        .materialize(&[])
        .invoke(
            "meeting_history",
            parse_json("{}").unwrap(),
            ycoding_core::tools::context::Context::new("ses_lazy_hist", "god", "msg_h2", "call_h2")
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(listed_history.error.is_none());
    assert!(
        stringify_json(&listed_history.output.unwrap().structured).contains("Lazy design sync"),
        "meeting_history must read lazily started meeting"
    );

    let meeting_id = started.meeting_id.unwrap();
    let attempt = v5::MeetingJoinRequest {
        query: query.clone(),
        meeting_id: meeting_id.clone(),
        request_id: text("stale-join"),
        meet: text("abc-defg-hij"),
        speaking_enabled: false,
        mode: None,
        source: None,
        include_mic: None,
    };
    let prepared = snapshot_of(Some(&units(&meeting_id))).await;
    write_config(r#"{"enable":false,"provider":"google","google":{"profile":"test"}}"#);
    let _: v5::ConflictError = invoke(&env, "meeting.join", scope.clone(), attempt).await;
    assert_eq!(snapshot_of(Some(&units(&meeting_id))).await, prepared);
    assert!(attempts.is_empty(), "stale setup reached the bot");
    write_config(r#"{"enable":true,"provider":"google","google":{"profile":"test"}}"#);
    let joining: v5::MeetingSnapshot = invoke(
        &env,
        "meeting.join",
        scope.clone(),
        v5::MeetingJoinRequest {
            query: query.clone(),
            meeting_id: meeting_id.clone(),
            request_id: text("lazy-join"),
            meet: text("abc-defg-hij"),
            speaking_enabled: false,
            mode: None,
            source: None,
            include_mic: None,
        },
    )
    .await;
    assert_eq!(units(&joining.phase), "joining");
    loop {
        let state: v5::MeetingSnapshot = invoke(
            &env,
            "meeting.snapshot",
            scope.clone(),
            v5::MeetingSnapshotRequest {
                query: query.clone(),
                meeting_id: Some(meeting_id.clone()),
                include_transcript_channels: None,
            },
        )
        .await;
        if units(&state.phase) != "joining" {
            assert_eq!(units(&state.phase), "denied");
            break;
        }
        exec::yield_now().await;
    }
    for action in ["lookup", "create"] {
        assert_eq!(attempts.try_recv().unwrap(), (action, units(&meeting_id)));
    }

    core.shutdown().await.unwrap();
    assert!(!meeting_dir.join("bridge.json").exists());
    assert!(!meeting_dir.join("runtime.lock").exists());
    stop.send(()).unwrap();
    server.await.unwrap();
    assert!(attempts.is_empty());
}
