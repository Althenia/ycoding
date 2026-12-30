use super::{Environment, field, invoke, standard, string, support, text, units, v5};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use support::wire::{ask, location_scope, query};
use ycoding_core::{
    exec::{self, fs},
    ycoding_schema::{parse_json, session},
};

#[derive(Default)]
pub(super) struct Files(Vec<(PathBuf, Vec<u8>)>);

impl Files {
    pub(super) async fn capture(&mut self, directory: &Path, names: &[&str]) {
        for name in names {
            let file = directory.join(name);
            let bytes = fs::read(&file).await.unwrap();
            assert!(!bytes.is_empty(), "empty fixture: {name}");
            self.0.push((file, bytes));
        }
    }

    pub(super) async fn assert_unchanged(&self) {
        for (path, bytes) in &self.0 {
            let current = fs::read(path).await.unwrap();
            assert!(current == *bytes, "changed source: {}", path.display());
        }
    }
}

fn scope(query: &v5::LocationQuery) -> v5::Scope {
    location_scope(&units(
        query.location.as_ref().unwrap().directory.as_ref().unwrap(),
    ))
}

pub(super) async fn conflict(
    env: &Arc<Environment>,
    request: v5::MeetingReviseRequest,
    reason: &str,
) {
    let action = units(&request.action);
    let error: v5::ConflictError =
        invoke(env, "meeting.revise", scope(&request.query), request).await;
    let message = units(&error.message);
    assert!(
        message.contains(reason),
        "{action}: expected {reason}, got {message}"
    );
}

pub(super) async fn session_ids(env: &Arc<Environment>, directory: &str) -> BTreeSet<String> {
    let sessions: v5::SessionListResult = invoke(
        env,
        "session.list",
        support::machine(),
        v5::SessionListRequest {
            query: v5::SessionsQuery {
                directory: Some(text(directory)),
                limit: Some(50),
                ..Default::default()
            },
        },
    )
    .await;
    assert!(sessions.data.cursor.next.is_none());
    let rows = sessions.data.data.items;
    let ids = rows
        .iter()
        .map(|item| units(&item.id))
        .collect::<BTreeSet<_>>();
    assert_eq!(ids.len(), rows.len());
    ids
}

pub(super) async fn check_artifacts(
    env: &Arc<Environment>,
    screenshot: &v5::MeetingReviseRequest,
    handle: &str,
    moments: &[v5::MeetingMoment],
    root: &Path,
    originals: &mut Files,
) -> String {
    let package = handle.strip_suffix("/screenshots/frame_1000.png").unwrap();
    let relative = package.strip_prefix("yminutes://").unwrap();
    assert!(relative.split('/').all(
        |part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    ));
    let directory = root.join("minutes").join(relative);
    let frame = directory.join("screenshots/frame_1000.png");
    let source = root.join("project/sample.mp4");
    originals
        .capture(
            &directory,
            &[
                "manifest.json",
                "evidence.jsonl",
                "screenshots/frame_1000.png",
            ],
        )
        .await;
    let manifest = parse_json(
        &fs::read_to_string(directory.join("manifest.json"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(string(field(&manifest, "provider")), "replay");
    let evidence = fs::read_to_string(directory.join("evidence.jsonl"))
        .await
        .unwrap();
    assert_eq!(evidence.lines().count(), moments.len());
    for (row, moment) in evidence.lines().zip(moments) {
        let row = parse_json(row).unwrap();
        assert_eq!(
            moment.source_id,
            Some(text(string(field(&manifest, "source_id"))))
        );
        assert_eq!(moment.evidence_id, Some(text(string(field(&row, "id")))));
        assert_eq!(moment.segment.text, text(string(field(&row, "text"))));
    }
    conflict(
        env,
        v5::MeetingReviseRequest {
            request_id: text("no-frame-for-speech"),
            segment_id: Some(moments[0].segment.id.clone()),
            ..screenshot.clone()
        },
        "No frame",
    )
    .await;
    let selection = v5::MeetingReviseRequest {
        request_id: text("explicit-preview"),
        preview: Some(true),
        revision: Some(text(&moments[1].revision.to_string())),
        ..screenshot.clone()
    };
    let opened: v5::MeetingChange = invoke(
        env,
        "meeting.revise",
        scope(&selection.query),
        selection.clone(),
    )
    .await;
    let preview = opened
        .preview
        .expect("explicit frame requires the verified raw bytes");
    assert_eq!(preview.segment_id, moments[1].segment.id);
    assert_eq!(preview.revision, moments[1].revision);
    assert_eq!(preview.mime, text("image/png"));
    assert_eq!(preview.size_bytes as usize, preview.data.len());
    assert!(preview.data == fs::read(&frame).await.unwrap());
    conflict(
        env,
        v5::MeetingReviseRequest {
            request_id: text("stale-preview"),
            revision: Some(text("0")),
            ..selection.clone()
        },
        "changed",
    )
    .await;
    let saved = root.join("saved.png");
    let media = root.join("saved.mp4");
    fs::rename(&frame, &saved).await.unwrap();
    fs::rename(&source, &media).await.unwrap();
    conflict(
        env,
        v5::MeetingReviseRequest {
            request_id: text("missing-frame"),
            ..screenshot.clone()
        },
        "get_screenshot",
    )
    .await;
    fs::rename(&media, &source).await.unwrap();
    let mut different = fs::read(&saved).await.unwrap();
    different[0] ^= 1;
    fs::write(&frame, &different).await.unwrap();
    conflict(
        env,
        v5::MeetingReviseRequest {
            request_id: text("changed-frame"),
            ..screenshot.clone()
        },
        "get_screenshot",
    )
    .await;
    assert!(fs::read(&frame).await.unwrap() == different);
    fs::remove_file(&frame).await.unwrap();
    fs::rename(&saved, &frame).await.unwrap();
    let recovered: v5::MeetingChange = invoke(
        env,
        "meeting.revise",
        scope(&screenshot.query),
        v5::MeetingReviseRequest {
            request_id: text("restored-frame"),
            ..screenshot.clone()
        },
    )
    .await;
    assert_eq!(recovered.artifact, Some(text(handle)));
    originals.assert_unchanged().await;
    package.to_owned()
}

async fn owner(env: &Arc<Environment>, path: &str) -> v5::LosslessString {
    let session: v5::SessionCreateResult = invoke(
        env,
        "session.create",
        location_scope(path),
        v5::SessionCreateRequest {
            payload: v5::SessionCreateRequestPayload {
                title: Some(text("Independent Location")),
                ..Default::default()
            },
        },
    )
    .await;
    assert_eq!(session.data.location.directory, text(path));
    session.data.id
}

pub(super) async fn check_other_locations(
    env: &Arc<Environment>,
    root: &Path,
    screenshot: &v5::MeetingReviseRequest,
    package: &v5::MeetingReviseRequest,
) {
    let other = root.join("other");
    fs::create_dir(&other).await.unwrap();
    let path = other.to_str().unwrap();
    let foreign = owner(env, path).await;
    let denied: v5::InvalidRequestError = invoke(
        env,
        "meeting.revise",
        scope(&screenshot.query),
        v5::MeetingReviseRequest {
            request_id: text("foreign-session"),
            session_id: Some(foreign.clone()),
            ..screenshot.clone()
        },
    )
    .await;
    assert_eq!(denied.kind, Some(text("forbidden")));
    let attempt = v5::MeetingReviseRequest {
        query: query(path, None),
        session_id: Some(foreign),
        ..package.clone()
    };
    conflict(env, attempt.clone(), "YMinutes status").await;
    conflict(env, attempt, "outcome unknown").await;
    let history: v5::MeetingReview = invoke(
        env,
        "meeting.review",
        location_scope(path),
        v5::MeetingReviewRequest {
            query: query(path, None),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(history.cards.len(), 1);
    assert_eq!(history.cards[0].meeting.status, text("interrupted"));
    let rejected: v5::MeetingReview = invoke(
        env,
        "meeting.review",
        location_scope(path),
        v5::MeetingReviewRequest {
            query: query(path, None),
            meeting_id: Some(history.cards[0].meeting.meeting_id.clone()),
            ..Default::default()
        },
    )
    .await;
    assert!(rejected.moments.is_empty() && rejected.conclusions.is_empty());
    assert!(rejected.summary.is_none() && rejected.analysis_session.is_none());
    let inaccessible: v5::ConflictError = invoke(
        env,
        "meeting.review",
        location_scope(path),
        v5::MeetingReviewRequest {
            query: query(path, None),
            meeting_id: screenshot.meeting_id.clone(),
            ..Default::default()
        },
    )
    .await;
    assert!(units(&inaccessible.message).contains("no longer available"));
    let wrong = root.join("wrong-binding");
    let path = wrong.to_str().unwrap();
    let wrong_owner = owner(env, path).await;
    conflict(
        env,
        v5::MeetingReviseRequest {
            query: query(path, None),
            session_id: Some(wrong_owner),
            ..package.clone()
        },
        "Configure yminutes",
    )
    .await;
    let empty: v5::MeetingReview = invoke(
        env,
        "meeting.review",
        location_scope(path),
        v5::MeetingReviewRequest {
            query: query(path, None),
            ..Default::default()
        },
    )
    .await;
    assert!(empty.cards.is_empty());
}

async fn registry_ready(env: &Arc<Environment>, owner: &v5::LosslessString, connected: bool) {
    let core = env.services.core.as_ref().unwrap();
    let id = session::Id::new(units(owner)).unwrap();
    let (info, location) = core.locations.session_async(&id).await.unwrap();
    let runner = &location.production.as_ref().unwrap().runner;
    exec::timeout(Duration::from_secs(5), async {
        loop {
            let visible = runner.native_mcp_tools(&info).unwrap();
            let registered = visible.entries.values().any(|entry| {
                entry.tool.mcp().is_some_and(|tool| {
                    tool.server() == "yminutes" && tool.name() == "get_screenshot"
                })
            });
            if registered == connected {
                break;
            }
            exec::yield_now().await;
        }
    })
    .await
    .expect("YMinutes tool registry did not follow the connection");
}

pub(super) async fn reconnect_minutes(
    env: &Arc<Environment>,
    detail: &v5::MeetingReviewRequest,
    saved: &v5::MeetingReview,
    screenshot: &v5::MeetingReviseRequest,
    handle: &str,
) {
    let location = scope(&detail.query);
    let owner = screenshot.session_id.as_ref().unwrap();
    let _: v5::McpDisconnectResult = invoke(
        env,
        "mcp.disconnect",
        location.clone(),
        v5::McpDisconnectRequest {
            params: v5::McpDisconnectRequestParams {
                server: text("yminutes"),
            },
            query: detail.query.clone(),
        },
    )
    .await;
    registry_ready(env, owner, false).await;
    let offline: v5::MeetingReview =
        invoke(env, "meeting.review", location.clone(), detail.clone()).await;
    assert_eq!(&offline, saved);
    conflict(
        env,
        v5::MeetingReviseRequest {
            request_id: text("offline-frame"),
            ..screenshot.clone()
        },
        "YMinutes tool unavailable",
    )
    .await;
    let _: v5::McpConnectResult = invoke(
        env,
        "mcp.connect",
        location.clone(),
        v5::McpConnectRequest {
            params: v5::McpConnectRequestParams {
                server: text("yminutes"),
            },
            query: detail.query.clone(),
        },
    )
    .await;
    registry_ready(env, owner, true).await;
    let restored: v5::MeetingChange = invoke(
        env,
        "meeting.revise",
        location.clone(),
        v5::MeetingReviseRequest {
            request_id: text("reconnected-frame"),
            ..screenshot.clone()
        },
    )
    .await;
    assert_eq!(restored.artifact, Some(text(handle)));
    let online: v5::MeetingReview = invoke(env, "meeting.review", location, detail.clone()).await;
    assert_eq!(&online, saved);
}

pub(super) async fn reconnect_work(
    env: &Arc<Environment>,
    detail: &v5::MeetingReviewRequest,
    draft: v5::MeetingReviseRequest,
    linked: &v5::MeetingChange,
) {
    let server = support::start(env.services.clone(), standard().unwrap()).await;
    let location = scope(&detail.query);
    let mut wire = support::Client::open(server.address(), &[]).await.unwrap();
    let before: v5::MeetingReview = ask(
        &mut wire,
        "meeting.review",
        location.clone(),
        detail.clone(),
    )
    .await;
    let epoch = wire.epoch.clone();
    drop(wire);
    let mut wire = support::Client::open(server.address(), &[]).await.unwrap();
    assert_ne!(wire.epoch, epoch);
    let reopened: v5::MeetingReview = ask(
        &mut wire,
        "meeting.review",
        location.clone(),
        detail.clone(),
    )
    .await;
    assert_eq!(reopened, before);
    let work = reopened
        .conclusions
        .iter()
        .find(|c| Some(&c.finding.id) == draft.finding_id.as_ref())
        .unwrap();
    assert_eq!(work.work_session, linked.session_id);
    assert_eq!(work.work_state, Some(text("draft")));
    assert!(work.diff.is_none() && work.verification.is_none());
    for request in [
        draft.clone(),
        v5::MeetingReviseRequest {
            request_id: text("work-after-reconnect"),
            revision: Some(work.revision.clone()),
            ..draft
        },
    ] {
        let retry: v5::MeetingChange =
            ask(&mut wire, "meeting.revise", location.clone(), request).await;
        assert_eq!(&retry, linked);
    }
    let current: v5::MeetingReview =
        ask(&mut wire, "meeting.review", location, detail.clone()).await;
    assert_eq!(current, reopened);
    drop(wire);
    server.shutdown().await.unwrap();
}

pub(super) async fn reopen_package(
    env: &Arc<Environment>,
    package: v5::MeetingReviseRequest,
    original: &[v5::MeetingMoment],
    analysis: v5::MeetingReviseRequest,
    requests: &async_channel::Receiver<()>,
    release: async_channel::Sender<()>,
) {
    let location = scope(&package.query);
    let saved: v5::MeetingChange =
        invoke(env, "meeting.revise", location.clone(), package.clone()).await;
    let again: v5::MeetingChange =
        invoke(env, "meeting.revise", location.clone(), package.clone()).await;
    assert_eq!(saved, again);
    assert_ne!(Some(&saved.meeting_id), analysis.meeting_id.as_ref());
    let detail = v5::MeetingReviewRequest {
        query: package.query.clone(),
        meeting_id: Some(saved.meeting_id.clone()),
        ..Default::default()
    };
    let restored: v5::MeetingReview =
        invoke(env, "meeting.review", location.clone(), detail.clone()).await;
    assert_eq!(restored.cards.len(), 1);
    assert_eq!(restored.cards[0].meeting.title, text("Retained evidence"));
    assert_eq!(restored.moments.len(), original.len());
    for (now, before) in restored.moments.iter().zip(original) {
        assert_ne!(now.segment.id, before.segment.id);
        let mut expected = before.clone();
        expected.segment.id = now.segment.id.clone();
        assert_eq!(now, &expected);
    }
    assert!(restored.summary.is_none() && restored.conclusions.is_empty());
    assert!(requests.is_empty());
    let id = session::Id::new(units(restored.analysis_session.as_ref().unwrap())).unwrap();
    let request = v5::MeetingReviseRequest {
        request_id: text("cancelled-review"),
        text: Some(text("Cancel this private review")),
        meeting_id: detail.meeting_id.clone(),
        revision: Some(restored.cards[0].revision.clone()),
        ..analysis
    };
    let job = exec::spawn_local({
        let env = env.clone();
        let request = request.clone();
        async move { conflict(&env, request, "interrupted").await }
    });
    exec::timeout(Duration::from_secs(15), requests.recv())
        .await
        .expect("analysis did not reach the provider")
        .unwrap();
    let core = env.services.core.as_ref().unwrap();
    assert!(core.execution.is_active(&id));
    let running: v5::MeetingReview =
        invoke(env, "meeting.review", location.clone(), detail.clone()).await;
    assert_eq!(running.state, Some(text("running")));
    conflict(
        env,
        v5::MeetingReviseRequest {
            request_id: text("concurrent-review"),
            ..request
        },
        "already in progress",
    )
    .await;
    let cancel: v5::MeetingChange = invoke(
        env,
        "meeting.revise",
        location.clone(),
        v5::MeetingReviseRequest {
            action: text("cancel"),
            request_id: text("interrupt"),
            query: package.query.clone(),
            meeting_id: detail.meeting_id.clone(),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(cancel.meeting_id, saved.meeting_id);
    assert_eq!(cancel.state, text("interrupted"));
    exec::timeout(Duration::from_secs(10), job)
        .await
        .expect("analysis did not settle while the provider was held")
        .unwrap();
    assert!(!core.execution.is_active(&id));
    release.try_send(()).unwrap();
    let stopped: v5::MeetingReview =
        invoke(env, "meeting.review", location.clone(), detail.clone()).await;
    assert_eq!(stopped.moments, restored.moments);
    assert!(stopped.summary.is_none() && stopped.conclusions.is_empty());
    assert_eq!(stopped.state, Some(text("interrupted")));
    assert!(requests.is_empty());
    let _: v5::MeetingChange = invoke(
        env,
        "meeting.revise",
        location.clone(),
        v5::MeetingReviseRequest {
            query: package.query.clone(),
            action: text("delete"),
            request_id: text("erase-package-review"),
            meeting_id: detail.meeting_id,
            confirmed: Some(true),
            revision: Some(stopped.cards[0].revision.clone()),
            ..Default::default()
        },
    )
    .await;
    let empty: v5::MeetingReview = invoke(
        env,
        "meeting.review",
        location,
        v5::MeetingReviewRequest {
            query: package.query,
            ..Default::default()
        },
    )
    .await;
    assert!(empty.cards.is_empty());
}
