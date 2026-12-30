#[path = "meeting_engineering_support/implementation.rs"]
mod implementation;
mod meeting_engineering_support;
#[path = "support/production_owner.rs"]
mod production_owner;
mod support;

use meeting_engineering_support::{
    Files, check_artifacts, check_other_locations, conflict, reconnect_minutes, reconnect_work,
    reopen_package, session_ids,
};
use prost::{Message, Name};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use support::{text, units, wire::location_scope};
use ycoding_core::{
    exec,
    resources::{catalog::models_dev, config},
    ycoding_schema::{JsonValue, parse_json, session, stringify_json},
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
    let expected_error = support::operation(name)
        .error_types
        .contains(&R::full_name());
    let payload = match result.outcome.unwrap() {
        v5::result::Outcome::Success(value) => {
            assert!(
                !expected_error,
                "{name}: expected {}, got success",
                R::full_name()
            );
            value
        }
        v5::result::Outcome::Error(value) => {
            assert!(
                expected_error,
                "{name}: unexpected {}: {:?}",
                value.type_name,
                v5::InvalidRequestError::decode(value.payload.as_slice())
            );
            value
        }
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

fn field<'a>(v: &'a JsonValue, key: &str) -> &'a JsonValue {
    let JsonValue::Object(object) = v else {
        panic!("expected {key} object")
    };
    object.get(&key.into()).expect("required field")
}
fn list(v: &JsonValue) -> &[JsonValue] {
    let JsonValue::Array(items) = v else {
        panic!("expected list")
    };
    items
}
fn string(v: &JsonValue) -> &str {
    let JsonValue::String(text) = v else {
        panic!("expected text")
    };
    text.as_str().unwrap()
}

#[test]
fn imported_evidence_supports_one_private_review_and_one_deliberate_work_item() {
    production_owner::run(|host| {
        Box::pin(async move {
            exec::timeout(Duration::from_secs(90), engineering(host))
                .await
                .unwrap();
        })
    });
}

async fn engineering(host: &production_owner::Host) {
    let service = std::env::var("YCODING_TEST_YMINUTES_PROJECT")
        .expect("Set YCODING_TEST_YMINUTES_PROJECT to a local frozen YMinutes checkout");
    assert!(std::path::Path::new(&service).is_absolute());
    let listener = compio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (seen, requests) = async_channel::bounded(4);
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let (release, held) = async_channel::bounded(1);
    let (stop, stopped) = futures_channel::oneshot::channel();
    let router=axum::Router::new().route("/chat/completions",axum::routing::post(move |uri:http::Uri, headers:http::HeaderMap, body:axum::body::Bytes| {
        let seen=seen.clone();
        let held=held.clone();
        let ordinal=observed.fetch_add(1,Ordering::SeqCst);
        async move {
            assert_eq!(headers["authorization"],"Bearer synthetic-engineering");
            assert!(uri.query().is_none());
            let body=parse_json(std::str::from_utf8(&body).unwrap()).unwrap();
            assert_eq!(string(field(&body,"model")),"engineering-test");
            assert!(!stringify_json(&body).contains("\"tools\":"));
            let user=list(field(&body,"messages")).iter().find(|message|string(field(message,"role"))=="user").unwrap();
            let content=string(field(user,"content"));
            let data=parse_json(content.split_once('\n').unwrap().1).unwrap();
            assert_eq!(string(field(&data,"question")), match ordinal {
                0 => "Where does our implementation disagree?",
                1 => "Cancel this private review",
                _ => panic!("unexpected engineering model call"),
            });
            let segments=list(field(&data,"transcript"));
            assert_eq!(segments.len(),4);
            let ids=segments.iter().map(|segment|string(field(segment,"id"))).collect::<Vec<_>>();
            let refs=list(field(&data,"knowledge"));
            assert_eq!(refs.len(),2);
            let project=refs.iter().map(|source|string(field(source,"id"))).collect::<Vec<_>>();
            assert!(content.contains("optional") && content.contains("timezone_test") && content.contains("ไม่บังคับ"));
            assert_eq!(string(field(&refs[0],"target")),"api.json#L2-L2");
            assert_eq!(string(field(&refs[1],"target")),"test.py#L1-L1");
            assert!(!content.contains("yminutes://"));
            seen.try_send(()).unwrap();
            if ordinal == 1 {
                held.recv().await.unwrap();
            }
            let result=format!(r#"{{"summary":"Keep data_date optional. Check time zones.","findings":[{{"kind":"impact","summary":"Earlier proposal conflicts with contract","sourceSegmentIds":["{}","{}","{}"],"sourceIds":["{}"],"confidence":0.9}},{{"kind":"task","summary":"Validate time zones","sourceSegmentIds":["{}"],"sourceIds":["{}"],"acceptance":"Test invalid timezone","confidence":1}}],"proposals":[]}}"#,ids[0],ids[1],ids[2],project[0],ids[3],project[1]);
            let answer=stringify_json(&JsonValue::String(result.into()));
            let response=format!(r#"{{"id":"one","choices":[{{"index":0,"delta":{{"content":{answer}}},"finish_reason":"stop"}}]}}"#);
            axum::http::Response::builder().header("content-type","text/event-stream").body(axum::body::Body::from(format!("data: {response}\n\ndata: [DONE]\n\n"))).unwrap()
        }
    }));
    let server = exec::spawn_local(async move {
        cyper_axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
            .unwrap()
    });
    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "meeting-engineering-{}",
        ycoding_core::meeting::store::uuid().unwrap()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let roots = config::Roots::development(&root).unwrap();
    roots.initialize().unwrap();
    let directory = root.join("project");
    std::fs::create_dir_all(&directory).unwrap();
    let directory = directory.canonicalize().unwrap();

    std::fs::write(
        directory.join("api.json"),
        "{\n  \"data_date\": \"optional\"\n}\n",
    )
    .unwrap();
    std::fs::write(directory.join("test.py"), "def timezone_test(): pass\n").unwrap();
    let media = std::process::Command::new("ffmpeg")
        .current_dir(&directory)
        .args([
            "-nostdin",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=320x240:d=5",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=330:duration=5",
            "-shortest",
            "-c:v",
            "mpeg4",
            "-c:a",
            "aac",
            "sample.mp4",
        ])
        .status()
        .unwrap();
    assert!(media.success());
    std::fs::write(directory.join("replay.jsonl"),r#"{"type":"speech","track":"remote","start_ms":100,"end_ms":990,"text":"เสนอให้ data_date เป็น required","precision":"segment","languages":["th","en"],"final":true,"provenance":{"method":"input_transcription"}}
{"type":"ocr","track":"screen","start_ms":1000,"end_ms":1200,"text":"data_date: optional","precision":"frame","final":true,"provenance":{"method":"ocr"}}
{"type":"speech","track":"remote","start_ms":1500,"end_ms":2700,"text":"ถอนข้อเสนอ ไม่บังคับ data_date","precision":"segment","languages":["th","en"],"final":true,"provenance":{"method":"input_transcription"}}
{"type":"speech","track":"remote","start_ms":2800,"end_ms":3600,"text":"ตกลง เพิ่ม tests for invalid timezone","precision":"segment","languages":["th","en"],"final":true,"provenance":{"method":"input_transcription"}}
"#).unwrap();
    let project = stringify_json(&JsonValue::String(service.into()));
    let mut originals = Files::default();
    originals
        .capture(
            &directory,
            &["api.json", "test.py", "sample.mp4", "replay.jsonl"],
        )
        .await;
    let home = stringify_json(&JsonValue::String(
        root.join("minutes").to_str().unwrap().into(),
    ));
    let env_keys = [
        "UV_OFFLINE",
        "UV_CACHE_DIR",
        "UV_PROJECT_ENVIRONMENT",
        "UV_PYTHON",
        "PATH",
    ]
    .into_iter()
    .map(|key| {
        format!(
            "\"{key}\":{}",
            stringify_json(&JsonValue::String(std::env::var(key).unwrap().into()))
        )
    })
    .collect::<Vec<_>>()
    .join(",");
    let binding = |cwd: &str| {
        format!(
            r#"{{"servers":{{"yminutes":{{"type":"local","codemode":false,{cwd}"command":["uv","run","--frozen","--project",{project},"yminutes","mcp"],"environment":{{"YMINUTES_HOME":{home},{env_keys}}}}}}}}}"#
        )
    };
    let wrong = root.join("wrong-binding");
    exec::fs::create_dir(&wrong).await.unwrap();
    let wrong_binding = binding(r#""cwd":".","#);
    exec::fs::write(
        wrong.join("ycoding.json"),
        format!(r#"{{"mcp":{wrong_binding}}}"#),
    )
    .await
    .unwrap();
    let minutes = binding("");
    std::fs::write(roots.config.join("ycoding.json"),format!(r#"{{"efficiency":{{"prediction":"off"}},"model":{{"providerID":"openai","model":"engineering-test"}},"providers":{{"openai":{{"settings":{{"baseURL":"{endpoint}"}}}}}},"meeting":{{"enable":true}},"mcp":{minutes},"agents":{{"god":{{"permissions":[{{"action":"read","resource":"*","effect":"allow"}},{{"action":"yminutes_*","resource":"*","effect":"allow"}},{{"action":"edit","resource":"*","effect":"deny"}}]}}}}}}"#)).unwrap();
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

    let owner: v5::SessionCreateResult = invoke(
        &env,
        "session.create",
        scope.clone(),
        v5::SessionCreateRequest {
            payload: v5::SessionCreateRequestPayload {
                title: Some(text("Private project")),
                ..Default::default()
            },
        },
    )
    .await;
    let session_id = Some(owner.data.id);
    let history = v5::MeetingReviewRequest {
        query: query.clone(),
        limit: Some(2),
        ..Default::default()
    };
    let page: v5::MeetingReview =
        invoke(&env, "meeting.review", scope.clone(), history.clone()).await;
    assert!(page.cards.is_empty());
    let import = v5::MeetingReviseRequest {
        query: query.clone(),
        session_id: session_id.clone(),
        request_id: text("import"),
        action: text("import"),
        path: Some(text("sample.mp4")),
        replay: Some(text("replay.jsonl")),
        provider: Some(text("replay")),
        text: Some(text("API discussion")),
        ..Default::default()
    };
    let imported: v5::MeetingChange =
        invoke(&env, "meeting.revise", scope.clone(), import.clone()).await;
    let again: v5::MeetingChange = invoke(&env, "meeting.revise", scope.clone(), import).await;
    assert_eq!(imported, again);
    assert_eq!(units(&imported.state), "imported");
    assert!(requests.is_empty());
    let meeting_id = Some(imported.meeting_id.clone());
    let detail = v5::MeetingReviewRequest {
        meeting_id: meeting_id.clone(),
        ..history.clone()
    };
    let first: v5::MeetingReview =
        invoke(&env, "meeting.review", scope.clone(), detail.clone()).await;
    assert_eq!(first.cards.len(), 1);
    assert_eq!(first.cards[0].meeting.meeting_id, imported.meeting_id);
    assert_eq!(first.cards[0].meeting.session_id, session_id);
    assert_eq!(units(&first.cards[0].source), "YMinutes");
    assert!(first.conclusions.is_empty() && first.summary.is_none());
    let analysis = first.analysis_session.as_ref().unwrap();
    assert_ne!(Some(analysis), session_id.as_ref());
    let analysis_id = session::Id::new(units(analysis)).unwrap();
    let private = core
        .sessions
        .get_async(&analysis_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        private.agent.unwrap().as_str(),
        Some("meeting-intelligence")
    );
    assert_eq!(
        private.location.directory.as_lossless().as_str(),
        Some(path)
    );
    assert!(!core.execution.is_active(&analysis_id));
    let before_work = session_ids(&env, path).await;
    assert_eq!(before_work.len(), 2);
    assert!(before_work.contains(&units(analysis)));
    assert!(before_work.contains(&units(session_id.as_ref().unwrap())));
    assert_eq!(first.moments.len(), 2);
    assert!(first.moments.iter().all(|m| m.finalised));
    assert_eq!(
        units(&first.moments[0].segment.text),
        "เสนอให้ data_date เป็น required"
    );
    assert_eq!(first.moments[0].segment.start_ms, Some(100));
    assert_eq!(units(&first.moments[1].segment.text), "data_date: optional");
    assert!(first.moments[1].frame_id.is_some());
    assert_eq!(first.moments[0].segment.end_ms, Some(990));
    assert_eq!(first.moments[0].languages, [text("th"), text("en")]);
    assert_eq!(first.moments[0].track, Some(text("remote")));
    assert_eq!(first.moments[0].speaker, Some(text("unknown")));
    assert_eq!(first.moments[1].track, Some(text("screen")));
    assert_eq!(first.moments[1].precision, Some(text("frame")));
    assert_eq!(first.moments[1].segment.start_ms, Some(1000));
    assert_eq!(first.moments[1].segment.end_ms, Some(1200));
    let next = v5::MeetingReviewRequest {
        cursor: Some(first.cursor.clone().unwrap()),
        ..detail.clone()
    };
    let second: v5::MeetingReview = invoke(&env, "meeting.review", scope.clone(), next).await;
    assert!(second.cursor.is_none());
    assert_eq!(second.moments.len(), 2);
    assert_eq!(second.moments[0].segment.start_ms, Some(1500));
    assert_eq!(second.moments[0].segment.end_ms, Some(2700));
    assert_eq!(
        units(&second.moments[1].segment.text),
        "ตกลง เพิ่ม tests for invalid timezone"
    );
    assert_eq!(second.moments[1].segment.start_ms, Some(2800));
    assert_eq!(second.moments[1].segment.end_ms, Some(3600));
    let moments = [first.moments.clone(), second.moments.clone()].concat();
    for (index, moment) in moments.iter().enumerate() {
        assert_eq!(moment.sequence, index as u64 + 1);
        assert!(moment.finalised);
        assert_eq!(moment.revision, 1);
        assert_eq!(moment.evidence_revision, Some(1));
        assert_eq!(moment.raw_text.as_ref(), Some(&moment.segment.text));
    }
    assert_eq!(
        units(&second.moments[0].segment.text),
        "ถอนข้อเสนอ ไม่บังคับ data_date"
    );
    let base = v5::MeetingReviseRequest {
        query: query.clone(),
        meeting_id: meeting_id.clone(),
        session_id: session_id.clone(),
        revision: Some(first.cards[0].revision.clone()),
        ..Default::default()
    };
    let screenshot = v5::MeetingReviseRequest {
        action: text("frame"),
        request_id: text("screenshot"),
        segment_id: Some(first.moments[1].segment.id.clone()),
        ..base.clone()
    };
    let frame: v5::MeetingChange =
        invoke(&env, "meeting.revise", scope.clone(), screenshot.clone()).await;
    assert!(
        frame.preview.is_none(),
        "handle lookup must never load a preview"
    );
    let frame_handle = units(frame.artifact.as_ref().unwrap());
    assert!(units(&frame.artifact.unwrap()).ends_with("frame_1000.png"));
    let clip: v5::MeetingChange = invoke(
        &env,
        "meeting.revise",
        scope.clone(),
        v5::MeetingReviseRequest {
            action: text("clip"),
            request_id: text("audio"),
            segment_id: Some(first.moments[0].segment.id.clone()),
            ..base.clone()
        },
    )
    .await;
    assert!(units(&clip.artifact.unwrap()).ends_with(".wav"));
    let package = check_artifacts(
        &env,
        &screenshot,
        &frame_handle,
        &moments,
        &root,
        &mut originals,
    )
    .await;
    let by_handle = v5::MeetingReviseRequest {
        action: text("import"),
        request_id: text("open-saved-package"),
        query: query.clone(),
        session_id: session_id.clone(),
        package: Some(text(&package)),
        text: Some(text("Retained evidence")),
        ..Default::default()
    };
    conflict(
        &env,
        v5::MeetingReviseRequest {
            request_id: text("import"),
            ..by_handle.clone()
        },
        "another import",
    )
    .await;
    check_other_locations(&env, &root, &screenshot, &by_handle).await;
    assert!(requests.is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let analyze = v5::MeetingReviseRequest {
        action: text("analyze"),
        request_id: text("review"),
        paths: vec![text("api.json#L2-L2"), text("test.py")],
        text: Some(text("Where does our implementation disagree?")),
        ..base.clone()
    };
    let analysis_started = std::time::Instant::now();
    let _: v5::MeetingChange = invoke(&env, "meeting.revise", scope.clone(), analyze.clone()).await;
    requests.recv().await.unwrap();
    let findings: v5::MeetingReview =
        invoke(&env, "meeting.review", scope.clone(), detail.clone()).await;
    assert_eq!(findings.conclusions.len(), 2);
    eprintln!(
        "loopback: {} ms from analysis dispatch to readable findings",
        analysis_started.elapsed().as_millis()
    );
    assert_eq!(findings.sources.len(), 2);
    assert!(
        findings
            .sources
            .iter()
            .any(|source| units(&source.path) == "api.json"
                && source.first_line == 2
                && source.last_line == 2)
    );
    assert_eq!(findings.analysis_session, first.analysis_session);
    assert_eq!(
        findings.summary,
        Some(text("Keep data_date optional. Check time zones."))
    );
    assert_eq!(findings.state, Some(text("done")));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let impact = findings
        .conclusions
        .iter()
        .find(|c| units(&c.kind) == "impact")
        .unwrap();
    assert_eq!(impact.citations.len(), 1);
    assert_eq!(units(&impact.citations[0].path), "api.json");
    assert_eq!(impact.citations[0].first_line, 2);
    assert_eq!(units(&impact.finding.status), "unconfirmed");
    assert_eq!(impact.citations[0].last_line, 2);
    assert_eq!(
        impact.citations[0].excerpt,
        Some(text("  \"data_date\": \"optional\""))
    );
    assert!(!units(&impact.citations[0].revision).is_empty());
    let cited: v5::MeetingReview = invoke(
        &env,
        "meeting.review",
        scope.clone(),
        v5::MeetingReviewRequest {
            finding_id: Some(impact.finding.id.clone()),
            limit: Some(3),
            ..detail.clone()
        },
    )
    .await;
    assert_eq!(cited.moments, moments[..3]);
    assert_eq!(cited.conclusions.as_slice(), std::slice::from_ref(impact));
    let task = findings
        .conclusions
        .iter()
        .find(|c| units(&c.kind) == "task")
        .unwrap();
    assert_eq!(
        units(task.acceptance.as_ref().unwrap()),
        "Test invalid timezone"
    );
    assert!(task.work_session.is_none());
    assert_eq!(
        task.finding.segment_ids.as_slice(),
        std::slice::from_ref(&moments[3].segment.id)
    );
    assert_eq!(task.citations.len(), 1);
    assert_eq!(task.citations[0].path, text("test.py"));
    assert_eq!(
        task.citations[0].excerpt,
        Some(text("def timezone_test(): pass"))
    );
    assert_ne!(task.citations[0].revision, impact.citations[0].revision);
    let unconfirmed = v5::MeetingReviseRequest {
        action: text("draft"),
        request_id: text("premature-work"),
        finding_id: Some(task.finding.id.clone()),
        revision: Some(task.revision.clone()),
        ..base.clone()
    };
    conflict(&env, unconfirmed.clone(), "Confirm").await;
    let _: v5::MeetingChange = invoke(
        &env,
        "meeting.revise",
        scope.clone(),
        v5::MeetingReviseRequest {
            revision: Some(findings.cards[0].revision.clone()),
            ..analyze.clone()
        },
    )
    .await;
    assert!(requests.is_empty());
    let remote = advertised_workspace(&env, path).await;
    let reread: v5::MeetingReview = invoke(
        &env,
        "meeting.review",
        remote,
        v5::MeetingReviewRequest {
            query: Default::default(),
            ..detail.clone()
        },
    )
    .await;
    assert_eq!(reread.conclusions, findings.conclusions);
    reconnect_minutes(&env, &detail, &findings, &screenshot, &frame_handle).await;
    assert_eq!(session_ids(&env, path).await, before_work);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let _: v5::MeetingChange = invoke(
        &env,
        "meeting.revise",
        scope.clone(),
        v5::MeetingReviseRequest {
            action: text("confirm"),
            request_id: text("approve"),
            finding_id: Some(task.finding.id.clone()),
            revision: Some(task.revision.clone()),
            ..base.clone()
        },
    )
    .await;
    let confirmed: v5::MeetingReview =
        invoke(&env, "meeting.review", scope.clone(), detail.clone()).await;
    let task = confirmed
        .conclusions
        .iter()
        .find(|c| units(&c.kind) == "task")
        .unwrap();
    assert_eq!(units(&task.finding.status), "confirmed");
    assert!(task.work_session.is_none());
    assert_ne!(unconfirmed.revision.as_ref(), Some(&task.revision));
    conflict(
        &env,
        v5::MeetingReviseRequest {
            request_id: text("stale-draft"),
            ..unconfirmed
        },
        "finding changed",
    )
    .await;
    conflict(
        &env,
        v5::MeetingReviseRequest {
            request_id: text("stale-analysis"),
            revision: Some(findings.cards[0].revision.clone()),
            ..analyze.clone()
        },
        "Meeting changed",
    )
    .await;
    assert_eq!(session_ids(&env, path).await, before_work);
    let draft = v5::MeetingReviseRequest {
        action: text("draft"),
        request_id: text("work"),
        finding_id: Some(task.finding.id.clone()),
        revision: Some(task.revision.clone()),
        ..base.clone()
    };
    let linked: v5::MeetingChange =
        invoke(&env, "meeting.revise", scope.clone(), draft.clone()).await;
    let replayed: v5::MeetingChange =
        invoke(&env, "meeting.revise", scope.clone(), draft.clone()).await;
    assert_eq!(linked, replayed);
    reconnect_work(&env, &detail, draft, &linked).await;
    let link = linked.session_id.unwrap();
    let sid = session::Id::new(units(&link)).unwrap();
    assert!(core.sessions.get_async(&sid).await.unwrap().is_some());
    assert!(!core.execution.is_active(&sid));
    let mut expected = before_work;
    assert!(expected.insert(units(&link)));
    assert_eq!(session_ids(&env, path).await, expected);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    eprintln!(
        "loopback: {} analysis calls through work retry and reconnect",
        calls.load(Ordering::SeqCst)
    );
    let correction = v5::MeetingReviseRequest {
        action: text("correct"),
        request_id: text("withdraw"),
        segment_id: Some(first.moments[0].segment.id.clone()),
        revision: Some(text("1")),
        text: Some(text("ถอนข้อเสนอ data_date")),
        ..base.clone()
    };
    let _: v5::MeetingChange =
        invoke(&env, "meeting.revise", scope.clone(), correction.clone()).await;
    let corrected: v5::MeetingReview =
        invoke(&env, "meeting.review", scope.clone(), detail.clone()).await;
    assert_eq!(corrected.moments[0].revision, 2);
    let mut updated = first.moments[0].clone();
    updated.revision = 2;
    updated.segment.text = text("ถอนข้อเสนอ data_date");
    assert_eq!(corrected.moments, [updated, first.moments[1].clone()]);
    assert!(corrected.summary.is_none());
    assert_eq!(
        corrected.moments[0].raw_text.as_ref(),
        Some(&first.moments[0].segment.text)
    );
    assert!(
        corrected
            .conclusions
            .iter()
            .any(|c| c.finding.id == impact.finding.id && c.stale_reason.is_some())
    );
    assert!(
        corrected
            .conclusions
            .iter()
            .any(|c| c.work_session.as_ref() == Some(&link) && c.stale_reason.is_none())
    );
    conflict(
        &env,
        v5::MeetingReviseRequest {
            request_id: text("stale-correction"),
            text: Some(text("data_date required")),
            ..correction
        },
        "Evidence changed",
    )
    .await;
    let stale = corrected
        .conclusions
        .iter()
        .find(|c| c.finding.id == impact.finding.id)
        .unwrap();
    assert_ne!(stale.revision, impact.revision);
    conflict(
        &env,
        v5::MeetingReviseRequest {
            request_id: text("confirm-stale-evidence"),
            action: text("confirm"),
            finding_id: Some(stale.finding.id.clone()),
            revision: Some(stale.revision.clone()),
            ..base.clone()
        },
        "Supporting evidence changed",
    )
    .await;
    conflict(
        &env,
        v5::MeetingReviseRequest {
            request_id: text("stale-delete"),
            action: text("delete"),
            confirmed: Some(true),
            revision: Some(confirmed.cards[0].revision.clone()),
            ..base.clone()
        },
        "Meeting changed",
    )
    .await;
    let unchanged: v5::MeetingReview =
        invoke(&env, "meeting.review", scope.clone(), detail.clone()).await;
    assert_eq!(unchanged, corrected);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let _: v5::MeetingChange = invoke(
        &env,
        "meeting.revise",
        scope.clone(),
        v5::MeetingReviseRequest {
            action: text("delete"),
            request_id: text("erase"),
            revision: Some(corrected.cards[0].revision.clone()),
            confirmed: Some(true),
            ..base
        },
    )
    .await;
    let page: v5::MeetingReview = invoke(&env, "meeting.review", scope.clone(), history).await;
    assert!(page.cards.is_empty());
    assert!(requests.is_empty());
    assert!(
        core.sessions
            .get_async(&analysis_id)
            .await
            .unwrap()
            .is_none(),
        "private analysis must not remain in the Session store after deletion"
    );
    assert!(core.sessions.get_async(&sid).await.unwrap().is_some());
    assert!(directory.join("sample.mp4").is_file());
    originals.assert_unchanged().await;
    let removed: v5::ConflictError = invoke(&env, "meeting.review", scope.clone(), detail).await;
    assert!(units(&removed.message).contains("no longer available"));
    conflict(&env, screenshot, "no longer available").await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    reopen_package(&env, by_handle, &moments, analyze, &requests, release).await;
    originals.assert_unchanged().await;
    assert!(core.sessions.get_async(&sid).await.unwrap().is_some());
    assert!(!core.execution.is_active(&sid));
    core.shutdown().await.unwrap();
    stop.send(()).unwrap();
    server.await.unwrap();
    assert!(requests.is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}
