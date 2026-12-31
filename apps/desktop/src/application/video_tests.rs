use super::workspace_page_tests::workspace_support::{
    Script, assert_request_data, operation, success,
};
use super::*;
use crate::{
    ui_state_tests::{CLIP, EDIT, image_state, video_call, video_receipt},
    video::{Owner, Prepared, Receipt, Status},
};
use ycoding_protocol::{
    domain_json::{self, Domain},
    v5,
};

fn binary(
    request: v5::Request,
    bytes: Vec<u8>,
    size: usize,
    revision: &str,
    mime: &str,
) -> v5::Result {
    let op = operation(&request);
    let response = Domain::Object(vec![
        ("data".encode_utf16().collect(), Domain::Bytes(bytes)),
        (
            "revision".encode_utf16().collect(),
            Domain::Text(revision.encode_utf16().collect()),
        ),
        ("size".encode_utf16().collect(), Domain::Number(size as f64)),
        (
            "mime".encode_utf16().collect(),
            Domain::Text(mime.encode_utf16().collect()),
        ),
    ]);
    let payload = domain_json::encode(&op.result_type, &response, 1024 * 1024).unwrap();
    v5::Result {
        request_id: request.request_id,
        operation_id: op.operation_id,
        settlement: op.settlement,
        outcome: Some(v5::result::Outcome::Success(v5::TypedPayload {
            type_name: op.result_type.clone(),
            payload,
        })),
    }
}

fn video_state(raw: &Value) -> (Snapshot, Owner) {
    let snapshot = Snapshot::default();
    let state = image_state(json!([video_call("clip", raw.clone())]));
    let owner = Owner::for_message(&state, "msg_art", CLIP).unwrap();
    *lock(&snapshot) = Arc::new(state);
    (snapshot, owner)
}

#[compio::test]
async fn generated_video_prepared_read_checks_owner_scope_bounds_revision_and_stops_at_terminal() {
    for (mode, expected) in [
        ("ok", 2),
        ("wrong owner", 1),
        ("wrong path", 1),
        ("oversize", 1),
        ("denied", 1),
        ("no preview", 1),
        ("revision", 2),
        ("wrong job", 2),
        ("stale", 2),
        ("switched", 1),
        ("unmounted", 0),
    ] {
        let (snapshot, owner) = video_state(&video_receipt(CLIP, 2, "generating"));
        let data = video_receipt(
            if mode == "wrong job" { EDIT } else { CLIP },
            if mode == "stale" { 1 } else { 3 },
            "cancelled",
        );
        let data = serde_json::to_vec(&data).unwrap();
        let held = snapshot.clone();
        let client = Script::new(move |request| {
            let snapshot = held.clone();
            let data = data.clone();
            Box::pin(async move {
                assert_eq!(request.scope.target, Some(session_scope("ses_art")));
                let id = format!("video:{CLIP}:status");
                match operation(&request).diagnostic_name.as_str() {
                    "session.artifact.resolve" => {
                        assert_request_data(
                            &request,
                            json!({"params":{"sessionID":"ses_art","artifactID":id}}),
                        );
                        if mode == "switched" {
                            update(&snapshot, |s| {
                                s.chat.selected_session = Some("ses_other".into())
                            });
                        }
                        let mut value = json!({"artifactID":id,"ownerSessionID":"ses_art","displayName":"Status",
                            "resolvedPath":id,"kind":"json","mime":"application/json","size":data.len(),
                            "modifiedMs":0,"revision":"status-v3","status":"ready","actions":["preview"]});
                        match mode {
                            "wrong owner" => value["ownerSessionID"] = json!("ses_other"),
                            "wrong path" => value["resolvedPath"] = json!("/private-path"),
                            "oversize" => value["size"] = json!(8193),
                            "denied" => value["status"] = json!("denied"),
                            "no preview" => value["actions"] = json!([]),
                            _ => {}
                        }
                        Ok(success(request, value))
                    }
                    "session.artifact.read" => {
                        assert_request_data(
                            &request,
                            json!({"params":{"sessionID":"ses_art","artifactID":id,"path":id,
                            "expectedRevision":"status-v3","offset":0,"length":data.len()}}),
                        );
                        let size = data.len();
                        Ok(binary(
                            request,
                            data,
                            size,
                            if mode == "revision" {
                                "v4"
                            } else {
                                "status-v3"
                            },
                            "application/json",
                        ))
                    }
                    other => panic!("unexpected operation: {other}"),
                }
            })
        });
        let workspace = Workspace::default();
        workspace.connect(4, client.clone()).unwrap();
        let mut view = View {
            selected: Some("ses_art".into()),
            ..Default::default()
        };
        let mut jobs = JoinSet::new();
        if mode == "unmounted" {
            update(&snapshot, |s| s.page = ui::Page::Settings);
        }
        for _ in 0..2 {
            video_jobs::handle(
                &workspace,
                &snapshot,
                &mut view,
                &mut jobs,
                crate::video::Command::Watch(owner.clone(), 1),
            );
        }
        assert_eq!(jobs.len(), usize::from(expected > 0));
        if expected > 0 {
            crate::runtime::timeout(Duration::from_secs(3), jobs.join_next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
        }
        assert_eq!(client.calls().len(), expected, "{mode}");
        let state = lock(&snapshot);
        let ready = state.chat.videos.jobs.get(CLIP);
        if mode == "switched" {
            assert!(
                ready.is_none(),
                "the old Session's placeholder must retire with its request"
            );
        }
        if mode == "ok" {
            assert_eq!(ready.unwrap().job.stage, Status::Cancelled);
            assert!(ready.unwrap().source.is_none());
        } else {
            assert!(
                ready.is_none_or(|p| p.error.is_some() && p.source.is_none()),
                "{mode}"
            );
        }
    }
}

#[compio::test]
async fn generated_video_reopen_reads_only_prepared_status_and_poster_before_play() {
    use crate::video::{Command, digest};
    for (mode, expected) in [
        ("ok", 5),
        ("foreign poster", 4),
        ("corrupt", 5),
        ("no download", 3),
        ("wrong kind", 1),
        ("revoked", 5),
    ] {
        let (snapshot, owner) = video_state(&video_receipt(CLIP, 1, "queued"));
        let mut raw = video_receipt(CLIP, 7, "completed");
        let poster = vec![
            0xff, 0xd8, 0xff, 0xc0, 0, 11, 8, 0, 180, 1, 64, 1, 1, 0x11, 0, 0xff, 0xd9,
        ];
        raw["poster"]["bytes"] = json!(poster.len());
        raw["poster"]["digest"] = json!(digest(&poster));
        let status = serde_json::to_vec(&raw).unwrap();
        let held = snapshot.clone();
        let count = std::sync::atomic::AtomicUsize::new(0);
        let client = Script::new(move |request| {
            let index = count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let state = held.clone();
            let status = status.clone();
            let poster = poster.clone();
            Box::pin(async move {
                assert_eq!(request.scope.target, Some(session_scope("ses_art")));
                let (part, kind, mime, size) = match index {
                    0 | 1 => ("status", "json", "application/json", status.len()),
                    2 => ("original", "video", "video/mp4", 22 * 1024 * 1024),
                    3 | 4 => ("poster", "image", "image/jpeg", poster.len()),
                    _ => panic!("unsolicited media request"),
                };
                let id = format!("video:{CLIP}:{part}");
                let pin = format!("{CLIP}:{part}:7");
                if index == 1 || index == 4 {
                    assert_eq!(operation(&request).diagnostic_name, "session.artifact.read");
                    assert_request_data(
                        &request,
                        json!({"params":{"sessionID":"ses_art","artifactID":id,"path":id,
                        "expectedRevision":pin,"offset":0,"length":size}}),
                    );
                    let mut data = if index == 1 { status } else { poster };
                    if index == 4 && mode == "corrupt" {
                        data[12] ^= 1;
                    }
                    if index == 4 && mode == "revoked" {
                        update(&state, |s| s.chat.videos.blocked = true);
                    }
                    return Ok(binary(request, data, size, &pin, mime));
                }
                assert_eq!(
                    operation(&request).diagnostic_name,
                    "session.artifact.resolve"
                );
                assert_request_data(
                    &request,
                    json!({"params":{"sessionID":"ses_art","artifactID":id}}),
                );
                let mut reply = json!({"artifactID":id,"ownerSessionID":"ses_art","displayName":"Video",
                    "resolvedPath":id,"kind":kind,"mime":mime,"size":size,"modifiedMs":1,"revision":pin,"status":"ready",
                    "actions":["preview"]});
                if index > 0 && mode != "no download" {
                    reply["actions"] = json!(["preview", "download"]);
                }
                if index == 3 && mode == "foreign poster" {
                    reply["ownerSessionID"] = json!("ses_other");
                }
                if index == 0 && mode == "wrong kind" {
                    reply["kind"] = json!("video");
                }
                Ok(success(request, reply))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(4, client.clone()).unwrap();
        let mut view = View {
            selected: Some("ses_art".into()),
            ..Default::default()
        };
        let mut jobs = JoinSet::new();
        video_jobs::handle(
            &workspace,
            &snapshot,
            &mut view,
            &mut jobs,
            Command::Watch(owner.clone(), 9),
        );
        crate::runtime::timeout(Duration::from_secs(3), jobs.join_next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(client.calls().len(), expected, "{mode}");
        video_jobs::handle(
            &workspace,
            &snapshot,
            &mut view,
            &mut jobs,
            Command::Leave(owner.clone(), 8),
        );
        {
            let state = lock(&snapshot);
            if mode == "ok" {
                let prepared = owner.prepared(&state).unwrap();
                assert!(prepared.source.as_ref().unwrap().current(&state));
                assert_eq!(prepared.job.stage, Status::Completed);
                assert_eq!(
                    prepared.poster.as_ref().unwrap().len(),
                    raw["poster"]["bytes"].as_u64().unwrap() as usize
                );
            } else {
                assert!(
                    state
                        .chat
                        .videos
                        .jobs
                        .get(CLIP)
                        .is_none_or(|p| p.source.is_none() && p.poster.is_none()),
                    "{mode}"
                );
            }
        }
        video_jobs::handle(
            &workspace,
            &snapshot,
            &mut view,
            &mut jobs,
            Command::Leave(owner, 9),
        );
        assert!(lock(&snapshot).chat.videos.jobs.is_empty());
        assert!(view.videos.is_empty());
        assert_eq!(client.calls().len(), expected);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn generated_video_player_stops_on_denied_ranges_and_fences_late_replies_after_remount() {
    const SIZE: usize = 22 * 1024 * 1024;
    for mode in [
        "ok",
        "denied",
        "pin",
        "mime",
        "remounted",
        "remounted-denied",
    ] {
        let raw = video_receipt(CLIP, 7, "completed");
        let (snapshot, owner) = video_state(&raw);
        let mut held = Prepared::new(owner, Receipt::parse(&raw).unwrap());
        held.token = 1;
        let selection = held.selection();
        let source = selection.media(SIZE as u64, "clip-v7".into());
        held.source = Some(source.clone());
        held.poster = Some(vec![1, 2, 3].into());
        update(&snapshot, |state| {
            state.chat.videos.jobs.insert(CLIP.into(), held);
        });
        let pending = snapshot.clone();
        let client = Script::new(move |request| {
            let pending = pending.clone();
            Box::pin(async move {
                assert_eq!(operation(&request).diagnostic_name, "session.artifact.read");
                assert_eq!(request.scope.target, Some(session_scope("ses_art")));
                let id = format!("video:{CLIP}:original");
                assert_request_data(
                    &request,
                    json!({"params":{"sessionID":"ses_art","artifactID":id,"path":id,
                    "expectedRevision":"clip-v7","offset":SIZE-3,"length":3}}),
                );
                if mode.starts_with("remounted") {
                    update(&pending, |state| {
                        let held = state.chat.videos.jobs.get_mut(CLIP).unwrap();
                        held.token = 2;
                        held.source = Some(held.selection().media(SIZE as u64, "clip-v7".into()));
                    });
                }
                if mode.ends_with("denied") {
                    return Err(crate::client::ClientError::Authentication);
                }
                Ok(binary(
                    request,
                    vec![3, 4, 5],
                    SIZE,
                    if mode == "pin" { "changed" } else { "clip-v7" },
                    if mode == "mime" {
                        "text/html"
                    } else {
                        "video/mp4"
                    },
                ))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(4, client.clone()).unwrap();
        let runtime = CompioHandle::new("video-player-range").unwrap();
        let app = DesktopApplication {
            meeting: None,
            commands: Mutex::new(None),
            snapshot,
            workspace,
            safety: crate::live_control::Safety::new().0,
            worker: Mutex::new(Some(ControllerWorker {
                controller: runtime.spawn(async {}),
                runtime,
                _guard: CompioHandle::new("video-player-guard").unwrap(),
            })),
        };
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        app.media_range(
            &source,
            (SIZE - 3) as u64,
            2048,
            Box::new(move |bytes| tx.send(bytes).unwrap()),
        )
        .unwrap();
        let reply = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(reply, (mode == "ok").then_some(vec![3, 4, 5]), "{mode}");
        let state = app.snapshot();
        let current = &state.chat.videos.jobs[CLIP];
        if mode == "ok" || mode.starts_with("remounted") {
            assert!(
                current.error.is_none() && current.source.is_some() && current.poster.is_some()
            );
            assert_eq!(selection.current(&state).is_some(), mode == "ok");
            assert!(current.source.as_ref().unwrap().current(&state));
            assert_eq!(source.current(&state), mode == "ok");
        } else {
            assert!(
                current.error.is_some() && current.source.is_none() && current.poster.is_none(),
                "{mode}"
            );
            assert!(
                app.media_range(
                    &source,
                    0,
                    3,
                    Box::new(|_| panic!("read after access ended"))
                )
                .is_none()
            );
        }
        assert_eq!(client.calls().len(), 1);
        app.shutdown();
    }
}

#[compio::test]
async fn generated_video_explicit_export_streams_verified_bytes_and_never_overwrites() {
    let root = std::env::temp_dir().join(format!("video-save-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("sailboat.mp4");
    let block = crate::artifact::SAVE_CHUNK_BYTES as usize;
    let data = Arc::new(
        (0..2 * block + 219)
            .map(|n| (n % 251) as u8)
            .collect::<Vec<_>>(),
    );
    let mut raw = video_receipt(CLIP, 7, "completed");
    raw["original"]["bytes"] = json!(data.len());
    raw["original"]["digest"] = json!(crate::video::digest(&data));
    for (mode, expected) in [
        ("corrupt", 3),
        ("changed", 1),
        ("success", 3),
        ("exists", 0),
    ] {
        let (snapshot, owner) = video_state(&raw);
        let mut ready = Prepared::new(owner, Receipt::parse(&raw).unwrap());
        let selection = ready.selection();
        let source = selection.media(data.len() as u64, "clip-v7".into());
        ready.source = Some(source.clone());
        update(&snapshot, |s| {
            s.chat.videos.jobs.insert(CLIP.into(), ready);
        });
        let payload = data.clone();
        let offset = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let client = Script::new(move |request| {
            let bytes = payload.clone();
            let from = offset.fetch_add(block, std::sync::atomic::Ordering::Relaxed);
            Box::pin(async move {
                assert_eq!(operation(&request).diagnostic_name, "session.artifact.read");
                assert_eq!(request.scope.target, Some(session_scope("ses_art")));
                let id = format!("video:{CLIP}:original");
                let end = bytes.len().min(from + block);
                assert_request_data(
                    &request,
                    json!({"params":{"sessionID":"ses_art","artifactID":id,"path":id,
                    "expectedRevision":"clip-v7","offset":from,"length":end-from}}),
                );
                let mut chunk = bytes[from..end].to_vec();
                if mode == "corrupt" && from == block {
                    chunk[1] ^= 1;
                }
                Ok(binary(
                    request,
                    chunk,
                    bytes.len(),
                    if mode == "changed" {
                        "clip-v8"
                    } else {
                        "clip-v7"
                    },
                    "video/mp4",
                ))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(4, client.clone()).unwrap();
        let result = save_artifact_original(
            &workspace,
            4,
            "ses_art",
            &source.target,
            path.clone(),
            Some((&snapshot, &selection)),
        )
        .await;
        assert_eq!(result.is_ok(), mode == "success", "{mode}");
        assert_eq!(client.calls().len(), expected, "{mode}");
        if matches!(mode, "success" | "exists") {
            assert_eq!(std::fs::read(&path).unwrap(), *data);
        } else {
            assert!(!path.exists());
        }
        assert_eq!(
            std::fs::read_dir(&root).unwrap().count(),
            usize::from(path.exists())
        );
    }
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(root).unwrap();
}
