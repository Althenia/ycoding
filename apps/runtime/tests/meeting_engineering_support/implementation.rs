use super::{
    Core, Environment, JsonValue, LocalAuth, Metadata, Options, Production, Store, Subscriptions,
    config, exec, field, list, location_scope, models_dev, parse_json, production_owner, session,
    session_ids, standard, string, stringify_json, support, text, units, v5,
};
use prost::Message;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use support::wire::{ask, query, refuse};
use ycoding_core::{
    exec::fs,
    meeting::{
        discovery,
        intelligence::stable_id,
        store::{Change, MeetingDatabase, from_store, now, uuid},
    },
    ycoding_schema::{ObjectEncoder, session_message},
    ycoding_store::native::{DatabaseKind, catalog},
};

#[path = "revision.rs"]
mod revision;

const PHASE: &str = "YCODING_TEST_MEETING_IMPLEMENTATION_PHASE";
const TEST: &str =
    "implementation::reviewed_implementation_runs_once_and_reopens_prior_step_evidence";

#[test]
fn reviewed_implementation_runs_once_and_reopens_prior_step_evidence() {
    isolated(TEST, &["run", "reopen"]);
}

#[test]
fn corrected_finding_requires_new_work_and_never_relabels_prior_results() {
    isolated(
        "implementation::corrected_finding_requires_new_work_and_never_relabels_prior_results",
        &["correction"],
    );
}

fn isolated(test: &str, phases: &[&str]) {
    if let Ok(phase) = std::env::var(PHASE) {
        assert!(phases.contains(&phase.as_str()));
        let root = std::env::current_dir().unwrap();
        assert!(root.ends_with("meeting-implementation"));
        production_owner::run(move |host| {
            Box::pin(async move {
                exec::timeout(Duration::from_secs(60), exercise(host, root, &phase))
                    .await
                    .expect("linked work did not settle");
            })
        });
        return;
    }
    let root = std::env::temp_dir().join(format!("meeting-work-{}", uuid().unwrap()));
    std::fs::create_dir(&root).unwrap();
    let project = root.join("meeting-implementation");
    for folder in [
        "home",
        "config",
        "data",
        "state",
        "cache",
        "tmp",
        "meeting-implementation",
    ] {
        std::fs::create_dir(root.join(folder)).unwrap();
    }
    for &phase in phases {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child.env_clear();
        for key in [
            "PATH",
            "SystemRoot",
            "COMSPEC",
            "PATHEXT",
            "LD_LIBRARY_PATH",
            "DYLD_LIBRARY_PATH",
            "DYLD_FALLBACK_LIBRARY_PATH",
            "DYLD_FRAMEWORK_PATH",
        ] {
            if let Some(value) = std::env::var_os(key) {
                child.env(key, value);
            }
        }
        let result = child
            .args(["--exact", test, "--nocapture", "--test-threads=1"])
            .current_dir(&project)
            .env(PHASE, phase)
            .env("HOME", root.join("home"))
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env("TMPDIR", root.join("tmp"))
            .env("YCODING_DISABLE_MODELS_FETCH", "true")
            .output();
        let passed = result.as_ref().is_ok_and(|output| {
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains("test result: ok. 1 passed;")
        });
        if !passed || phases.last() == Some(&phase) {
            std::fs::remove_dir_all(&root).unwrap();
        }
        let output = result.unwrap();
        let errors = String::from_utf8_lossy(&output.stderr);
        let site = errors
            .lines()
            .find(|line| line.contains(" panicked at "))
            .unwrap_or("no assertion location");
        assert!(
            passed,
            "meeting implementation {phase}: {}: {site}",
            output.status
        );
    }
}

#[derive(Clone, Copy)]
struct Finding {
    key: &'static str,
    file: &'static str,
    before: &'static str,
    after: &'static str,
    command: &'static str,
    exit: u8,
}

const TIMEZONE: Finding = Finding {
    key: "invalid-zone",
    file: "timezone.txt",
    before: "invalid=accept",
    after: "invalid=reject",
    command: "grep -Fxq invalid=reject timezone.txt",
    exit: 0,
};
const OTHER: Finding = Finding {
    key: "other-report",
    file: "report.txt",
    before: "mode=legacy",
    after: "mode=pending",
    command: "grep -Fxq mode=release report.txt",
    exit: 1,
};

impl Finding {
    fn review(self, path: &str) -> v5::MeetingReviewRequest {
        v5::MeetingReviewRequest {
            query: query(path, None),
            meeting_id: Some(text(&format!("meeting-{}", self.key))),
            finding_id: Some(text(self.key)),
            ..Default::default()
        }
    }

    async fn seed(self, db: &MeetingDatabase, project: &Path) {
        let id = self.key;
        let meeting = format!("meeting-{id}");
        let target = format!("{}#L1-L1", self.file);
        let revision = stable_id(&[&target, self.before]);
        let source = stable_id(&["project", &target, &revision]);
        let at = now();
        fs::write(project.join(self.file), format!("{}\n", self.before))
            .await
            .unwrap();
        db.create_meeting(&meeting, id, &format!("ses_analysis_{id}"))
            .await
            .unwrap();
        let segment = format!(
            r#"{{"id":"moment-{id}","meetingID":"{meeting}","sequence":1,"source":"remote","speakerID":"unknown","startMs":100,"endMs":800,"rawText":"Review {id}","text":"Review {id}","state":"final","model":"synthetic","createdAt":"{at}"}}"#
        );
        db.put_segment(&from_store(&parse_json(&segment).unwrap()).unwrap())
            .await
            .unwrap();
        let finding = format!(
            r#"{{"id":"{id}","meetingID":"{meeting}","kind":"task","summary":"Change {id}","acceptance":"{}","sourceSegmentIds":["moment-{id}"],"citations":[{{"id":"{source}","server":"project","target":"{target}","revision":"{revision}","content":"{}","retrievedAt":"{at}"}}],"confidence":1,"status":"unconfirmed","createdAt":"{at}"}}"#,
            self.command, self.before
        );
        db.put_finding(&from_store(&parse_json(&finding).unwrap()).unwrap())
            .await
            .unwrap();
        db.update_meeting(&meeting, Some("stopped"), Change::Keep, Change::Keep)
            .await
            .unwrap();
    }
}

async fn boot(
    host: &production_owner::Host,
    root: &Path,
    endpoint: &str,
    phase: &str,
) -> Arc<Environment> {
    let roots = config::Roots::development(root).unwrap();
    roots.initialize().unwrap();
    let directory = root.join("project");
    if phase != "reopen" {
        fs::create_dir(&directory).await.unwrap();
    }
    if phase == "run" {
        let data = discovery::directory(&directory, Some(&roots.data), &roots.os_home).unwrap();
        let db = exec::spawn_blocking(move || MeetingDatabase::open(&data.join("meetings.redb")))
            .await
            .unwrap()
            .unwrap();
        TIMEZONE.seed(&db, &directory).await;
        OTHER.seed(&db, &directory).await;
        db.close().await.unwrap();
    }
    let settings = if phase == "correction" {
        r#""meeting":{"enable":true,"google":{"profile":"synthetic-unused"}},"permissions":[{"action":"read","resource":"timezone.txt","effect":"allow"},{"action":"edit","resource":"timezone.txt","effect":"allow"},{"action":"shell","resource":"grep *","effect":"allow"}]"#
    } else {
        r#""meeting":{"enable":true},"permissions":[{"action":"edit","resource":"timezone.txt","effect":"allow"},{"action":"edit","resource":"report.txt","effect":"allow"},{"action":"shell","resource":"grep *","effect":"allow"}]"#
    };
    fs::write(roots.config.join("ycoding.json"), format!(r#"{{"efficiency":{{"title":"off","prediction":"off"}},"model":{{"providerID":"openai","model":"engineering-test"}},"providers":{{"openai":{{"settings":{{"baseURL":"{endpoint}"}}}}}},{settings}}}"#)).await.unwrap();
    let file = root.join("store.redb");
    let store = if phase != "reopen" {
        Store::initialize(
            file,
            Options::core(),
            catalog(DatabaseKind::Core),
            Metadata::new([19; 16], 1),
        )
    } else {
        Store::open(file, Options::core(), catalog(DatabaseKind::Core))
    }
    .unwrap();
    let core = Core::production(&host.owner, host.retain(store, None), Production {
        analytics: roots.data.join("analytics"),
        configuration: config::LoadOptions {
            directory,
            roots: roots.clone(),
            project: true,
            file: None,
            content: None,
            env: BTreeMap::from([
                ("OPENAI_API_KEY".into(), "synthetic-work".into()),
                ("XDG_DATA_HOME".into(), roots.data.to_str().unwrap().into()),
            ]),
        },
        catalog: models_dev::Options {
            source: "https://models.invalid".into(),
            cache: roots.cache.join("models.json"),
            file: None,
            bundled: Some(parse_json(r#"{"openai":{"id":"openai","name":"Fixture","env":["OPENAI_API_KEY"],"npm":"@ai-sdk/openai-compatible","models":{"engineering-test":{"id":"engineering-test","name":"Engineering","release_date":"2026-01-01","attachment":false,"reasoning":false,"tool_call":true,"limit":{"context":128000,"output":8192}}}}}"#).unwrap()),
            fetch: false,
            user_agent: "meeting-work-test".into(),
        },
        steer: None,
        ripgrep: "rg".into(),
        meeting: phase != "correction",
    }).await.unwrap();
    Arc::new(Environment {
        services: super::Services {
            core: Some(core),
            ..support::services(LocalAuth::disabled(), false)
        },
        subscriptions: Subscriptions::default(),
        urls: Vec::new(),
        uploads: Default::default(),
    })
}

type Exchange = (JsonValue, futures_channel::oneshot::Sender<String>);

fn call(name: &str, arguments: JsonValue) -> String {
    named_call(name, name, arguments)
}

fn named_call(id: &str, name: &str, arguments: JsonValue) -> String {
    let arguments = stringify_json(&JsonValue::String(stringify_json(&arguments).into()));
    format!(
        r#"{{"id":"step-{id}","choices":[{{"index":0,"delta":{{"tool_calls":[{{"index":0,"id":"call_{id}","type":"function","function":{{"name":"{name}","arguments":{arguments}}}}}]}},"finish_reason":"tool_calls"}}]}}"#
    )
}

fn result<'a>(request: &'a JsonValue, name: &str) -> &'a str {
    let id = format!("call_{name}");
    let mut results = list(field(request, "messages")).iter().filter(|message| {
        string(field(message, "role")) == "tool" && string(field(message, "tool_call_id")) == id
    });
    let result = results.next().expect("missing real tool result");
    assert!(results.next().is_none(), "duplicated tool result");
    string(field(result, "content"))
}

impl Finding {
    async fn implement(
        self,
        wire: &mut support::Client,
        core: &Core,
        path: &str,
        requests: &async_channel::Receiver<Exchange>,
    ) {
        let detail = self.review(path);
        let scope = location_scope(path);
        let change = |action: &str, revision: &v5::LosslessString| v5::MeetingReviseRequest {
            query: detail.query.clone(),
            meeting_id: detail.meeting_id.clone(),
            finding_id: detail.finding_id.clone(),
            request_id: text(&format!("{action}-{}", self.key)),
            action: text(action),
            revision: Some(revision.clone()),
            ..Default::default()
        };
        let initial: v5::MeetingReview =
            ask(wire, "meeting.review", scope.clone(), detail.clone()).await;
        let [task] = initial.conclusions.as_slice() else {
            panic!("expected one reviewed task")
        };
        assert_eq!(task.finding.id, text(self.key));
        assert_eq!(task.finding.status, text("unconfirmed"));
        assert_eq!(task.acceptance, Some(text(self.command)));
        let refused: v5::ConflictError = refuse(
            wire,
            "meeting.revise",
            scope.clone(),
            change("implement", &task.revision),
        )
        .await;
        assert!(units(&refused.message).contains("Confirm"));
        let _: v5::MeetingChange = ask(
            wire,
            "meeting.revise",
            scope.clone(),
            change("confirm", &task.revision),
        )
        .await;
        let confirmed: v5::MeetingReview =
            ask(wire, "meeting.review", scope.clone(), detail.clone()).await;
        let task = &confirmed.conclusions[0];
        assert_eq!(task.finding.status, text("confirmed"));
        assert!(task.work_session.is_none() && task.work_state.is_none());
        let draft: v5::MeetingChange = ask(
            wire,
            "meeting.revise",
            scope.clone(),
            change("draft", &task.revision),
        )
        .await;
        let draft_page: v5::MeetingReview =
            ask(wire, "meeting.review", scope.clone(), detail.clone()).await;
        let task = &draft_page.conclusions[0];
        let sid = units(draft.session_id.as_ref().unwrap());
        let id = session::Id::new(sid.clone()).unwrap();
        assert_eq!(task.work_session, draft.session_id);
        assert_eq!(task.work_state, Some(text("draft")));
        assert!(task.diff.is_none() && task.verification.is_none());
        assert!(!core.execution.is_active(&id) && requests.is_empty());
        let implement = change("implement", &task.revision);
        let pending: v5::MeetingChange =
            ask(wire, "meeting.revise", scope.clone(), implement.clone()).await;
        assert_eq!(pending.state, text("pending"));
        assert_eq!(pending.session_id, draft.session_id);
        let (opening, edit) = requests.recv().await.unwrap();
        let tools = list(field(&opening, "tools"));
        for name in ["edit", "shell"] {
            assert!(
                tools
                    .iter()
                    .any(|tool| string(field(field(tool, "function"), "name")) == name)
            );
        }
        let input = stringify_json(field(&opening, "messages"));
        for term in [
            self.command,
            &format!("meeting-{}", self.key),
            &format!("moment-{}", self.key),
            &units(&task.citations[0].revision),
        ] {
            assert!(input.contains(term), "missing handoff scope");
        }
        edit.send(call(
            "edit",
            ObjectEncoder::new()
                .field("path", self.file)
                .field("oldString", self.before)
                .field("newString", self.after)
                .finish(),
        ))
        .unwrap();
        let (edited, check) = requests.recv().await.unwrap();
        assert!(result(&edited, "edit").contains("Edited file successfully"));
        assert!(
            fs::read_to_string(Path::new(path).join(self.file))
                .await
                .unwrap()
                == format!("{}\n", self.after)
        );
        check
            .send(call(
                "shell",
                ObjectEncoder::new().field("command", self.command).finish(),
            ))
            .unwrap();
        let (checked, finish) = requests.recv().await.unwrap();
        assert!(
            result(&checked, "shell").contains(&format!("Command exited with code {}.", self.exit))
        );
        let running: v5::MeetingReview =
            ask(wire, "meeting.review", scope.clone(), detail.clone()).await;
        assert_eq!(running.conclusions[0].work_state, Some(text("running")));
        let replay: v5::MeetingChange = ask(wire, "meeting.revise", scope, implement).await;
        assert_eq!(pending, replay);
        if self.exit == 0 {
            finish.send(r#"{"id":"finish","choices":[{"index":0,"delta":{"content":"The selected rule is now in place."},"finish_reason":"stop"}]}"#.to_owned()).unwrap();
        } else {
            let _: v5::SessionInterruptResult = ask(
                wire,
                "session.interrupt",
                support::session_scope(&sid),
                v5::SessionInterruptRequest {
                    params: v5::SessionInterruptRequestParams {
                        expected_execution_id: None,
                        signal_only: None,
                        session_id: text(&sid),
                    },
                },
            )
            .await;
            drop(finish);
        }
        core.execution.await_idle(&id).await;
        assert!(requests.is_empty());
    }

    async fn assert_receipts(self, core: &Core, id: &session::Id) {
        assert!(!core.execution.is_active(id));
        let sessions = core.sessions.clone();
        let id = id.clone();
        let (events, messages) = exec::spawn_read_blocking(move || {
            assert!(sessions.pending_list(&id).unwrap().is_empty());
            let log = sessions
                .log_selected(
                    &id,
                    &[
                        "session.input.admitted.1",
                        "session.input.promoted.1",
                        "session.execution.started.1",
                        "session.execution.interrupted.1",
                        "session.execution.succeeded.1",
                        "session.execution.failed.1",
                    ],
                    None,
                    16,
                )
                .unwrap();
            assert!(log.next.is_none());
            (log.events, sessions.recent(&id, 16).unwrap())
        })
        .await
        .unwrap();
        let lifecycle = events
            .iter()
            .map(|e| e.event.0.event_type.as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            lifecycle,
            [
                "session.input.admitted",
                "session.execution.started",
                "session.input.promoted",
                if self.exit == 0 {
                    "session.execution.succeeded"
                } else {
                    "session.execution.interrupted"
                }
            ]
        );
        let users = messages
            .iter()
            .filter_map(|item| match item {
                session_message::Info::User(user) => Some(user),
                _ => None,
            })
            .collect::<Vec<_>>();
        let [user] = users.as_slice() else {
            panic!("expected one admitted user input")
        };
        assert!(user.time.consumed.is_some());
        assert_eq!(
            events[0].event.0.data.0.get(&"inputID".into()),
            Some(&JsonValue::String(user.id.as_lossless().clone()))
        );
        let steps = messages
            .iter()
            .filter_map(|item| match item {
                session_message::Info::Assistant(step) => Some(step),
                _ => None,
            })
            .collect::<Vec<_>>();
        let [edit, shell, finish] = steps.as_slice() else {
            panic!("expected an edit, one check and a separate terminal Step")
        };
        let edit = completed_tool(edit, "edit");
        let [file] = list(edit.structured.get(&"files".into()).unwrap()) else {
            panic!("expected one changed file")
        };
        assert_eq!(string(field(file, "file")), self.file);
        let patch = string(field(file, "patch"));
        assert!(patch.contains(&format!("-{}\n+{}\n", self.before, self.after)));
        let shell = completed_tool(shell, "shell");
        assert_eq!(
            string(shell.input.get(&"command".into()).unwrap()),
            self.command
        );
        assert_eq!(
            shell.structured.get(&"exit".into()),
            Some(&JsonValue::Number(f64::from(self.exit)))
        );
        assert!(
            finish
                .content
                .iter()
                .all(|part| !matches!(part, session_message::AssistantContent::Tool(_)))
        );
        assert!(finish.time.completed.is_some());
        if self.exit == 0 {
            assert!(finish.error.is_none());
            assert_eq!(finish.finish.as_ref().unwrap().0.as_str(), Some("stop"));
            assert!(finish.content.iter().any(|part| matches!(part, session_message::AssistantContent::Text(text) if text.text.as_str() == Some("The selected rule is now in place."))));
        } else {
            assert_eq!(
                finish.error.as_ref().unwrap().r#type.as_str(),
                Some("aborted")
            );
        }
    }
}

fn completed_tool<'a>(
    step: &'a session_message::Assistant,
    name: &str,
) -> &'a session_message::ToolStateCompleted {
    let [session_message::AssistantContent::Tool(tool)] = step.content.as_slice() else {
        panic!("expected one {name} tool call")
    };
    assert_eq!(tool.name.as_str(), Some(name));
    assert!(tool.time.completed.is_some());
    let session_message::ToolState::Completed(result) = &tool.state else {
        panic!("{name} tool failed")
    };
    result
}

async fn exercise(host: &production_owner::Host, root: PathBuf, phase: &str) {
    let listener = compio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (send, requests) = async_channel::bounded::<Exchange>(1);
    let (stop, stopped) = futures_channel::oneshot::channel();
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let router = axum::Router::new().route(
        "/chat/completions",
        axum::routing::post(
            move |uri: http::Uri, headers: http::HeaderMap, body: axum::body::Bytes| {
                calls.fetch_add(1, Ordering::SeqCst);
                let send = send.clone();
                async move {
                    assert!(
                        uri.query().is_none()
                            && headers["authorization"] == "Bearer synthetic-work"
                    );
                    let body = parse_json(std::str::from_utf8(&body).unwrap()).unwrap();
                    assert!(string(field(&body, "model")) == "engineering-test");
                    let (answer, reply) = futures_channel::oneshot::channel();
                    assert!(
                        send.try_send((body, answer)).is_ok(),
                        "unexpected additional provider call"
                    );
                    let data = reply.await.unwrap_or_default();
                    (
                        [("content-type", "text/event-stream")],
                        format!("data: {data}\n\ndata: [DONE]\n\n"),
                    )
                }
            },
        ),
    );
    let model = exec::spawn_local(async move {
        cyper_axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
            .unwrap()
    });
    let env = boot(host, &root, &endpoint, phase).await;
    let core = env.services.core.as_ref().unwrap();
    let server = support::start(env.services.clone(), standard().unwrap()).await;
    if phase == "correction" {
        revision::exercise(&env, &root, server.address(), &requests).await;
    } else {
        original(&env, &root, &server, &requests, phase == "run").await;
    }
    server.shutdown().await.unwrap();
    core.shutdown().await.unwrap();
    stop.send(()).unwrap();
    model.await.unwrap();
    assert!(requests.is_empty());
    if phase == "correction" {
        assert_eq!(
            count.load(Ordering::SeqCst),
            8,
            "two analyses and two three-Step inputs"
        );
    }
}

async fn original(
    env: &Arc<Environment>,
    root: &Path,
    server: &ycoding_runtime::Server,
    requests: &async_channel::Receiver<Exchange>,
    fresh: bool,
) {
    let core = env.services.core.as_ref().unwrap();
    let directory = root.join("project");
    let path = directory.to_str().unwrap();
    let mut wire = support::Client::open(server.address(), &[]).await.unwrap();
    if fresh {
        for finding in [TIMEZONE, OTHER] {
            finding.implement(&mut wire, core, path, requests).await;
        }
    }
    let ids = session_ids(env, path).await;
    assert_eq!(ids.len(), 2, "one Session per confirmed finding");
    let mut linked = std::collections::BTreeSet::new();
    for (finding, other) in [(TIMEZONE, OTHER), (OTHER, TIMEZONE)] {
        let detail = finding.review(path);
        let saved: v5::MeetingReview = ask(
            &mut wire,
            "meeting.review",
            location_scope(path),
            detail.clone(),
        )
        .await;
        let [item] = saved.conclusions.as_slice() else {
            panic!("expected only the selected finding")
        };
        let sid = units(item.work_session.as_ref().unwrap());
        assert!(ids.contains(&sid) && linked.insert(sid.clone()));
        let id = session::Id::new(sid.clone()).unwrap();
        let revision = item.revision.clone();
        finding.assert_receipts(core, &id).await;
        assert_eq!(item.finding.id, text(finding.key));
        assert_eq!(item.finding.status, text("confirmed"));
        assert_eq!(
            item.work_state,
            Some(text(if finding.exit == 0 {
                "completed"
            } else {
                "interrupted"
            }))
        );
        assert_eq!(saved.moments.len(), 1);
        assert_eq!(
            item.finding.segment_ids,
            [saved.moments[0].segment.id.clone()]
        );
        assert_eq!(item.citations.len(), 1);
        assert!(item.citations[0].excerpt == Some(text(finding.before)));
        let verification = units(
            item.verification
                .as_ref()
                .expect("lost shell exit from the Step before finish"),
        );
        assert_eq!(verification.matches("Shell exit ").count(), 1);
        assert!(verification.contains(&format!("Shell exit {}", finding.exit)));
        if finding.exit != 0 {
            assert!(!verification.to_ascii_lowercase().contains("passed"));
        }
        let diff = units(
            item.diff
                .as_ref()
                .expect("lost prior edit after the final Step"),
        );
        assert!(diff.contains(finding.file));
        assert!(diff.contains(&format!("-{}", finding.before)));
        assert!(diff.contains(&format!("+{}", finding.after)));
        let bytes = saved.encode_to_vec();
        for excluded in [other.key, other.file, other.after, "local-after-run"] {
            assert!(
                !bytes
                    .windows(excluded.len())
                    .any(|w| w == excluded.as_bytes()),
                "unrelated evidence in review"
            );
        }
        for other_id in ids.iter().filter(|other_id| *other_id != &sid) {
            assert!(
                !bytes
                    .windows(other_id.len())
                    .any(|w| w == other_id.as_bytes()),
                "unrelated Session exposed"
            );
        }
        let retry: v5::MeetingChange = ask(
            &mut wire,
            "meeting.revise",
            location_scope(path),
            v5::MeetingReviseRequest {
                action: text("implement"),
                request_id: text(&format!("retry-{}", finding.key)),
                query: detail.query.clone(),
                meeting_id: detail.meeting_id.clone(),
                finding_id: detail.finding_id.clone(),
                revision: Some(revision),
                ..Default::default()
            },
        )
        .await;
        assert_eq!(retry.session_id, item.work_session);
        assert_eq!(retry.state, text("pending"));
        core.execution.await_idle(&id).await;
        let after: v5::MeetingReview =
            ask(&mut wire, "meeting.review", location_scope(path), detail).await;
        assert!(after == saved, "retry changed the saved work projection");
        finding.assert_receipts(core, &id).await;
        let file = directory.join(finding.file);
        if fresh {
            assert!(fs::read_to_string(&file).await.unwrap() == format!("{}\n", finding.after));
            fs::write(file, "local-after-run\n").await.unwrap();
        } else {
            assert!(fs::read_to_string(file).await.unwrap() == "local-after-run\n");
        }
    }
    assert_eq!(session_ids(env, path).await, linked);
    assert!(
        requests.is_empty(),
        "review or retry re-executed the implementation"
    );
    drop(wire);
}
