#![cfg(unix)]
mod remote_derived_support;
mod support;
mod connector_support {
    pub const WAIT: std::time::Duration = super::support::WAIT;
}

use prost::{Message, Name};
use remote_derived_support::{Fixture, now, world};
use std::{fs, path::Path, sync::Arc};
use support::{operation, session_scope, text, units};
use tracing::instrument::WithSubscriber;
use ycoding_core::{
    resources::{attachment_store, reference},
    ycoding_schema::{DomainDecode, parse_json, session},
};
use ycoding_protocol::{decode_strict, v5};
use ycoding_runtime::{
    Environment, Settled,
    connector::{Credential, Enrolled, Peer},
    standard,
};

fn peer() -> Peer {
    Peer::authenticate(
        &Enrolled::new("https://relay.invalid", "device-a".into()).unwrap(),
        &Credential::new(
            "stand-in-token".into(),
            now() + 60_000,
            "https://relay.invalid".into(),
            "device-a".into(),
        ),
        now(),
    )
    .unwrap()
}

fn request(name: &str, session: &str, payload: Vec<u8>) -> v5::Request {
    v5::Request {
        request_id: "request-a".into(),
        operation_id: operation(name).operation_id,
        scope: session_scope(session),
        payload,
    }
}

fn prompt(session: &str, id: &str, uris: &[&str]) -> Vec<u8> {
    v5::SessionPromptRequest {
        params: v5::SessionPromptRequestParams {
            session_id: text(session),
        },
        payload: v5::SessionPromptRequestPayload {
            text_upload: None,
            id: Some(text(id)),
            text: text("see attachments"),
            files: Some(v5::SessionPromptRequestPayloadFiles {
                items: uris
                    .iter()
                    .map(|uri| v5::PromptInputFileAttachment {
                        uri: text(uri),
                        name: None,
                        description: None,
                        mention: None,
                    })
                    .collect(),
            }),
            agents: None,
            metadata: None,
            delivery: Some(v5::SessionPromptRequestPayloadDelivery::Queue as i32),
            resume: Some(false),
        },
    }
    .encode_to_vec()
}

fn upload(id: &str, index: u64, offset: u64, last: bool, data: &[u8]) -> Vec<u8> {
    v5::SessionAttachmentUploadRequest {
        payload: v5::SessionAttachmentUploadRequestPayload {
            upload_id: text(id),
            index,
            last,
            data: data.to_vec(),
            offset,
        },
    }
    .encode_to_vec()
}

fn success<T: Message + Name + Default>(settled: Option<Settled>) -> T {
    let Some(Settled::Result(result)) = settled else {
        panic!("expected inline result");
    };
    let outcome = result.outcome.unwrap();
    let v5::result::Outcome::Success(payload) = outcome else {
        panic!("expected success, got {outcome:?}");
    };
    assert_eq!(payload.type_name, T::full_name());
    decode_strict(&payload.payload).unwrap()
}

fn failure<E: Message + Name + Default>(settled: Option<Settled>) -> E {
    let Some(Settled::Result(result)) = settled else {
        panic!("expected inline result");
    };
    let Some(v5::result::Outcome::Error(payload)) = result.outcome else {
        panic!("expected failure");
    };
    assert_eq!(payload.type_name, E::full_name());
    decode_strict(&payload.payload).unwrap()
}

fn files(pending: &v5::SessionPendingUser) -> Vec<(String, String, Option<String>)> {
    pending
        .data
        .files
        .as_ref()
        .unwrap()
        .items
        .iter()
        .map(|file| {
            (
                units(&file.content.digest),
                units(&file.mime),
                file.name.as_ref().map(units),
            )
        })
        .collect()
}

async fn pending(
    environment: &Arc<Environment>,
    session: &str,
    id: &str,
) -> v5::SessionPendingUser {
    let settled = standard()
        .unwrap()
        .invoke(
            environment.clone(),
            "local".into(),
            request(
                "session.pending.list",
                session,
                v5::SessionPendingListRequest {
                    include_edit_revision: None,
                    params: v5::SessionPendingListRequestParams {
                        session_id: text(session),
                    },
                }
                .encode_to_vec(),
            ),
        )
        .await;
    let list: v5::SessionPendingListResult = match settled {
        Some(Settled::Bulk(bulk)) => {
            assert_eq!(bulk.type_name, v5::SessionPendingListResult::full_name());
            decode_strict(&bulk.body).unwrap()
        }
        inline => success(inline),
    };
    let mut matches = list.data.items.into_iter().filter_map(|item| {
        let Some(v5::session_pending_info::Kind::Value1(user)) = item.kind else {
            return None;
        };
        (units(&user.id) == id).then_some(user)
    });
    let user = matches
        .next()
        .expect("one pending prompt with the admitted ID");
    assert!(matches.next().is_none());
    user
}

async fn read(environment: &Arc<Environment>, session: &str, digest: &str) -> Vec<u8> {
    let settled = standard()
        .unwrap()
        .invoke(
            environment.clone(),
            "local".into(),
            request(
                "session.attachment.read",
                session,
                v5::SessionAttachmentReadRequest {
                    params: v5::SessionAttachmentReadRequestParams {
                        session_id: text(session),
                        digest: text(digest),
                    },
                }
                .encode_to_vec(),
            ),
        )
        .await;
    let Some(Settled::Asset { bulk, .. }) = settled else {
        panic!("expected an attachment asset");
    };
    bulk.body
}

fn uri(path: &Path) -> String {
    url::Url::from_file_path(path).unwrap().into()
}

fn managed_files(fixture: &Fixture) -> usize {
    fn count(path: &Path) -> usize {
        fs::read_dir(path).map_or(0, |entries| {
            entries
                .map(|entry| entry.unwrap().path())
                .map(|path| if path.is_dir() { count(&path) } else { 1 })
                .sum()
        })
    }
    count(&fixture.path.join("data/ycoding/attachments"))
}

fn oversized_png() -> Vec<u8> {
    let original = include_bytes!("../../core/src/resources/image/small.png");
    let mut chunk = b"tEXtcaption\0".to_vec();
    chunk.extend(std::iter::repeat_n(b'a', 70_000));
    let mut crc = !0u32;
    for byte in &chunk {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb88320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    let mut image = original[..original.len() - 12].to_vec();
    image.extend_from_slice(&((chunk.len() - 4) as u32).to_be_bytes());
    image.extend_from_slice(&chunk);
    image.extend_from_slice(&(!crc).to_be_bytes());
    image.extend_from_slice(&original[original.len() - 12..]);
    image
}

mod generated_reuse {
    use super::*;
    use ycoding_core::{
        ycoding_schema::{ObjectEncoder, prompt::FileAttachment},
        ycoding_store::session::NewEvent,
    };

    const IMAGE: &[u8] = include_bytes!("../../core/src/resources/image/small.png");

    async fn publish_image(fixture: &Fixture) -> FileAttachment {
        let data = fixture.platform.config.roots().data.clone();
        let content = ycoding_core::exec::spawn_blocking(move || {
            attachment_store::Store::new(data)
                .unwrap()
                .import(IMAGE)
                .unwrap()
        })
        .await
        .unwrap();
        let file = FileAttachment {
            content,
            mime: "image/png".into(),
            name: Some("crane.png".into()),
            description: Some("Saved original".into()),
            mention: None,
        };
        let uri = attachment_store::managed_uri(&file.content);
        let image = ObjectEncoder::new()
            .field("uri", uri.as_str())
            .field("file", &file)
            .field("provider", "gpt_image")
            .field("operation", "generate")
            .field("width", &8.0)
            .field("height", &6.0)
            .field("transparent", &true)
            .finish();
        let message = format!("msg_image_{}", fixture.root);
        let event = || {
            ObjectEncoder::new()
                .field("sessionID", fixture.root.as_str())
                .field("assistantMessageID", message.as_str())
        };
        let call = || event().field("callID", "create");
        for (index, (kind, data)) in [
            (
                "session.step.started.1",
                event()
                    .field("agent", "build")
                    .field(
                        "model",
                        &parse_json(r#"{"providerID":"fixture","id":"code"}"#).unwrap(),
                    )
                    .finish(),
            ),
            (
                "session.tool.input.started.1",
                call().field("name", "image_gen").finish(),
            ),
            (
                "session.tool.called.1",
                call()
                    .field(
                        "input",
                        &parse_json(r#"{"operation":"generate","prompt":"Fold a crane"}"#).unwrap(),
                    )
                    .field("executed", &false)
                    .finish(),
            ),
            (
                "session.tool.success.1",
                call()
                    .field("executed", &false)
                    .field(
                        "structured",
                        &ObjectEncoder::new().field("image", &image).finish(),
                    )
                    .field("content", &parse_json("[]").unwrap())
                    .finish(),
            ),
            (
                "session.step.ended.1",
                event()
                    .field("finish", "tool-calls")
                    .field("cost", &0.0)
                    .field(
                        "tokens",
                        &parse_json(
                            r#"{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}"#,
                        )
                        .unwrap(),
                    )
                    .finish(),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            world()
                .core
                .sessions
                .publish(NewEvent {
                    id: format!("evt_image_{}_{index}", fixture.root).into(),
                    aggregate_id: fixture.root.as_str().into(),
                    created: now(),
                    type_: kind.into(),
                    data,
                })
                .await
                .unwrap();
        }
        file
    }

    async fn reopened_uri(environment: &Arc<Environment>, owner: &str) -> String {
        let settled = standard()
            .unwrap()
            .invoke_remote(
                environment.clone(),
                "after-reload".into(),
                &peer(),
                request(
                    "session.snapshot",
                    owner,
                    v5::SessionSnapshotRequest {
                        params: v5::SessionSnapshotRequestParams {
                            session_id: text(owner),
                        },
                        query: v5::SessionSnapshotQuery::default(),
                    }
                    .encode_to_vec(),
                ),
            )
            .await;
        let page: v5::SessionSnapshotResult = match settled {
            Some(Settled::Bulk(bulk)) => decode_strict(&bulk.body).unwrap(),
            inline => success(inline),
        };
        let assistant = page
            .data
            .messages
            .items
            .iter()
            .find_map(|message| match &message.kind {
                Some(v5::session_message_info::Kind::Value8(assistant)) => Some(assistant),
                _ => None,
            })
            .expect("reloaded assistant");
        let Some(v5::session_message_assistant_content_item::Kind::Value3(tool)) =
            &assistant.content.items[0].kind
        else {
            panic!("image generation tool")
        };
        assert_eq!(units(&tool.name), "image_gen");
        let Some(v5::session_message_assistant_tool_state::Kind::Value3(completed)) =
            &tool.state.kind
        else {
            panic!("settled generation")
        };
        let entry = completed
            .structured
            .entries
            .iter()
            .find(|entry| units(&entry.key) == "image")
            .unwrap();
        let Some(v5::value::Kind::Object(image)) = &entry.value.kind else {
            panic!("image receipt")
        };
        let uri = image
            .entries
            .iter()
            .find(|entry| units(&entry.key) == "uri")
            .unwrap();
        let Some(v5::value::Kind::String(uri)) = &uri.value.kind else {
            panic!("managed URI")
        };
        units(uri)
    }

    fn selected(owner: &str, id: &str, uri: &str) -> v5::Request {
        let mut body: v5::SessionPromptRequest = decode_strict(&prompt(owner, id, &[uri])).unwrap();
        let input = &mut body.payload.files.as_mut().unwrap().items[0];
        input.name = Some(text("forged.jpeg"));
        input.description = Some(text("untrusted metadata"));
        input.mention = Some(v5::PromptMention {
            start: 0.0,
            end: 3.0,
            text: text("see"),
        });
        request("session.prompt", owner, body.encode_to_vec())
    }

    async fn assert_not_admitted(owner: &str, id: &str) {
        let session = session::Id::new(owner).unwrap();
        let id = ycoding_core::ycoding_schema::session_message::Id::new(id).unwrap();
        ycoding_core::exec::spawn_blocking(move || {
            let sessions = &world().core.sessions;
            assert!(sessions.admission(&session, &id, "user").unwrap().is_none());
            assert!(sessions.pending(&id).unwrap().is_none());
        })
        .await
        .unwrap();
    }

    async fn assert_original(
        environment: &Arc<Environment>,
        owner: &str,
        id: &str,
        file: &FileAttachment,
    ) {
        let projected = pending(environment, owner, id).await;
        let [stored] = projected.data.files.unwrap().items.try_into().unwrap();
        assert_eq!(units(&stored.mime), "image/png");
        assert_eq!(stored.name, Some(text("crane.png")));
        assert_eq!(stored.description, Some(text("Saved original")));
        assert!(stored.mention.is_none());
        assert_eq!(stored.content.bytes, IMAGE.len() as u64);
        assert_eq!(
            units(&stored.content.path),
            file.content.path.as_str().unwrap()
        );
        let digest = units(&stored.content.digest);
        assert_eq!(digest, file.content.digest.0.as_str().unwrap());
        assert_eq!(read(environment, owner, &digest).await, IMAGE);
    }

    #[compio::test]
    async fn local_selection_uses_the_generated_descriptor_not_client_metadata() {
        let fixture = Fixture::new().await;
        let file = publish_image(&fixture).await;
        let environment = fixture.environment(true);
        let owner = &fixture.root;
        let digest = file.content.digest.0.as_str().unwrap();
        assert_eq!(read(&environment, owner, digest).await, IMAGE);
        let id = "msg_reuse_local";
        let uri = attachment_store::managed_uri(&file.content);
        let admitted: v5::SessionPromptResult = success(
            standard()
                .unwrap()
                .invoke(
                    environment.clone(),
                    "local".into(),
                    selected(owner, id, &uri),
                )
                .await,
        );
        assert_eq!(units(&admitted.data.id), id);
        assert_original(&environment, owner, id, &file).await;
        fixture.close().await;
    }

    #[compio::test]
    async fn remote_selection_after_reload_uses_the_original_without_upload() {
        let fixture = Fixture::new().await;
        let file = publish_image(&fixture).await;
        let owner = &fixture.root;
        let uri = reopened_uri(&fixture.environment(true), owner).await;
        assert_eq!(uri, attachment_store::managed_uri(&file.content));
        let environment = fixture.environment(true);
        let id = "msg_reuse_remote";
        let dispatcher = standard().unwrap();
        let admitted: v5::SessionPromptResult = success(
            dispatcher
                .invoke_remote(
                    environment.clone(),
                    "reconnected".into(),
                    &peer(),
                    selected(owner, id, &uri),
                )
                .await,
        );
        assert_eq!(units(&admitted.data.id), id);
        assert_original(&environment, owner, id, &file).await;
        let repeated: v5::SessionPromptResult = success(
            dispatcher
                .invoke_remote(
                    fixture.environment(true),
                    "another-connection".into(),
                    &peer(),
                    selected(owner, id, "data:,changed"),
                )
                .await,
        );
        assert_eq!(repeated, admitted);
        assert_eq!(environment.uploads.retained(), (0, 0));
        assert_original(&environment, owner, id, &file).await;
        fixture.close().await;
    }

    #[compio::test]
    async fn local_raw_reuse_in_a_peer_session_never_confers_remote_image_ownership() {
        let fixture = Fixture::new().await;
        let file = publish_image(&fixture).await;
        let environment = fixture.environment(true);
        let dispatcher = standard().unwrap();
        let other = &fixture.other;
        let uri = attachment_store::managed_uri(&file.content);
        let id = "msg_reuse_ordinary";
        let _: v5::SessionPromptResult = success(
            dispatcher
                .invoke(
                    environment.clone(),
                    "local".into(),
                    request("session.prompt", other, prompt(other, id, &[&uri])),
                )
                .await,
        );
        let projected = pending(&environment, other, id).await;
        assert_eq!(
            files(&projected),
            [(
                file.content.digest.0.to_utf8().unwrap(),
                "image/png".into(),
                None
            )]
        );
        let stored = &projected.data.files.as_ref().unwrap().items[0];
        assert!(stored.mention.is_none() && stored.description.is_none());
        let changed = format!("{uri}?name=crane.png");
        for (id, session, value) in [
            ("msg_reuse_denied", other, &uri),
            ("msg_reuse_changed", &fixture.root, &changed),
        ] {
            let error: v5::InvalidRequestError = failure(
                dispatcher
                    .invoke_remote(
                        environment.clone(),
                        "remote".into(),
                        &peer(),
                        selected(session, id, value),
                    )
                    .await,
            );
            assert_eq!(
                units(&error.message),
                "Attachment is outside the Session Location and current catalog"
            );
            assert!(error.field.is_none());
            assert_not_admitted(session, id).await;
        }
        fixture.close().await;
    }

    #[compio::test]
    async fn corrupt_generated_bytes_cannot_fall_back_to_a_prior_admission() {
        let fixture = Fixture::new().await;
        let file = publish_image(&fixture).await;
        let environment = fixture.environment(true);
        let dispatcher = standard().unwrap();
        let owner = &fixture.root;
        let uri = attachment_store::managed_uri(&file.content);
        let _: v5::SessionPromptResult = success(
            dispatcher
                .invoke(
                    environment.clone(),
                    "local".into(),
                    selected(owner, "msg_prior_image", &uri),
                )
                .await,
        );
        let data = fixture.platform.config.roots().data.clone();
        let content = file.content.clone();
        let store = ycoding_core::exec::spawn_blocking(move || {
            let store = attachment_store::Store::new(data).unwrap();
            let path = store.absolute_path(&content).unwrap();
            let mut damaged = IMAGE.to_vec();
            damaged[12] ^= 1;
            fs::remove_file(&path).unwrap();
            fs::write(path, damaged).unwrap();
            store
        })
        .await
        .unwrap();
        let id = "msg_reuse_after_repair";
        let local = dispatcher
            .invoke(
                environment.clone(),
                "local".into(),
                selected(owner, id, &uri),
            )
            .await;
        let remote = dispatcher
            .invoke_remote(
                environment.clone(),
                "remote".into(),
                &peer(),
                selected(owner, id, &uri),
            )
            .await;
        for result in [local, remote] {
            let error: v5::InvalidRequestError = failure(result);
            assert_eq!(error.field, Some(text("files")));
            assert_eq!(
                units(&error.message),
                "Managed attachment failed integrity verification"
            );
        }
        assert_not_admitted(owner, id).await;
        let repaired = ycoding_core::exec::spawn_blocking(move || store.import(IMAGE).unwrap())
            .await
            .unwrap();
        assert_eq!(repaired, file.content);
        let _: v5::SessionPromptResult = success(
            dispatcher
                .invoke_remote(
                    environment.clone(),
                    "remote".into(),
                    &peer(),
                    selected(owner, id, &uri),
                )
                .await,
        );
        assert_original(&environment, owner, id, &file).await;
        fixture.close().await;
    }
}

#[compio::test]
async fn recorded_evidence_is_ordinary_prompt_text_across_remote_admission_and_local_reconciliation()
 {
    use ycoding_client::atelier::{Evidence, evidence_prompt};

    let fixture = Fixture::new().await;
    let environment = fixture.environment(true);
    let dispatcher = standard().unwrap();
    let id = "msg_compared";
    let attempt = |event: &str, result: &str| Evidence {
        session_id: fixture.root.clone(),
        message_id: "msg_reply".into(),
        event_id: event.into(),
        source: result.into(),
        label: "Run tests".into(),
        excerpt: result.into(),
    };
    let refs = [
        attempt("tool:fail", "1 failed · $example"),
        attempt("tool:pass", "All passed"),
    ];
    let question = evidence_prompt(&fixture.root, "Why did sorting change?", &refs, &refs).unwrap();
    let mut body =
        v5::SessionPromptRequest::decode(prompt(&fixture.root, id, &[]).as_slice()).unwrap();
    body.payload.text = text(&question);
    body.payload.files = None;
    let admitted: v5::SessionPromptResult = success(
        dispatcher
            .invoke_remote(
                environment.clone(),
                "remote-a".into(),
                &peer(),
                request("session.prompt", &fixture.root, body.encode_to_vec()),
            )
            .await,
    );
    body.payload.text = text("a later, different text");
    let receipt: v5::SessionPromptResult = success(
        dispatcher
            .invoke(
                environment.clone(),
                "local-a".into(),
                request("session.prompt", &fixture.root, body.encode_to_vec()),
            )
            .await,
    );
    assert_eq!(admitted.data.admitted_seq, receipt.data.admitted_seq);
    let projected = pending(&environment, &fixture.root, id).await;
    assert_eq!(projected.admitted_seq, admitted.data.admitted_seq);
    assert_eq!(units(&projected.data.text), question);
    assert!(projected.data.files.is_none());
    assert!(projected.data.agents.is_none());
    let [origin] = projected.data.metadata.unwrap().entries.try_into().unwrap();
    assert_eq!(units(&origin.key), "inputOrigin");
    assert_eq!(
        origin.value.kind,
        Some(v5::value::Kind::String(text("direct")))
    );
    fixture.close().await;
}

#[compio::test]
async fn local_prompt_reports_one_safe_info_outcome_per_request() {
    use std::{io, sync::Mutex};

    struct Log(Arc<Mutex<Vec<u8>>>);
    impl io::Write for Log {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let fixture = Fixture::new().await;
    let environment = fixture.environment(true);
    let dispatcher = standard().unwrap();
    let lines = Arc::new(Mutex::new(Vec::new()));
    let output = lines.clone();
    let _second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::new());
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || Log(output.clone()))
        .finish();
    async {
        let uri = "file:///private/synthetic-admission-secret.png";
        for (id, delivery, uris) in [
            (
                "msg_private_queue",
                Some(v5::SessionPromptRequestPayloadDelivery::Queue),
                &[][..],
            ),
            ("msg_private_steer", None, &[][..]),
            ("msg_private_invalid", None, &[uri][..]),
        ] {
            let mut body =
                v5::SessionPromptRequest::decode(prompt(&fixture.root, id, uris).as_slice())
                    .unwrap();
            body.payload.delivery = delivery.map(|value| value as i32);
            let result = dispatcher
                .invoke(
                    environment.clone(),
                    "local-a".into(),
                    request("session.prompt", &fixture.root, body.encode_to_vec()),
                )
                .await;
            if uris.is_empty() {
                let _: v5::SessionPromptResult = success(result);
            } else {
                let error: v5::InvalidRequestError = failure(result);
                assert_eq!(error.field.as_ref().map(units).as_deref(), Some("files"));
            }
        }
        let missing = "ses_private_missing";
        let _: v5::SessionNotFoundError = failure(
            dispatcher
                .invoke(
                    environment.clone(),
                    "local-a".into(),
                    request(
                        "session.prompt",
                        missing,
                        prompt(missing, "msg_missing", &[]),
                    ),
                )
                .await,
        );
        let _: v5::InvalidRequestError = failure(
            dispatcher
                .invoke(
                    environment.clone(),
                    "local-a".into(),
                    request("session.prompt", &fixture.root, vec![0xff]),
                )
                .await,
        );
    }
    .with_subscriber(subscriber)
    .await;
    fixture.close().await;

    let logs = String::from_utf8(lines.lock().unwrap().clone()).unwrap();
    let entries = logs
        .lines()
        .filter(|line| line.contains("prompt admission"))
        .collect::<Vec<_>>();
    assert_eq!(entries.len(), 5, "{logs}");
    for (entry, (outcome, reason)) in entries.iter().zip([
        ("queued", "admitted"),
        ("accepted", "admitted"),
        ("rejected", "attachment_invalid"),
        ("rejected", "session_not_found"),
        ("rejected", "invalid_request"),
    ]) {
        assert!(entry.contains("INFO"), "{entry}");
        assert!(entry.contains(&format!("outcome=\"{outcome}\"")), "{entry}");
        assert!(entry.contains(&format!("reason=\"{reason}\"")), "{entry}");
        assert!(entry.contains("session_ref="), "{entry}");
        assert!(entry.contains("request_ref="), "{entry}");
    }
    assert!(
        entries[..2]
            .iter()
            .all(|entry| entry.contains("input_ref="))
    );
    for value in [
        "see attachments",
        "synthetic-admission-secret",
        "file://",
        "msg_private_",
        "ses_private_missing",
        "request-a",
    ] {
        assert!(entries.iter().all(|entry| !entry.contains(value)), "{logs}");
    }
}

#[compio::test]
async fn local_staged_png_is_admitted_and_scoped_to_its_connection_and_session() {
    let fixture = Fixture::new().await;
    let environment = fixture.environment(true);
    let dispatcher = standard().unwrap();
    let image = oversized_png();
    let id = "3b4e28ba-2fa1-4d3b-9b5a-3f2b8f6c9d10";
    let unresolved = format!("ycoding-upload://{id}");
    let denied: v5::InvalidRequestError = failure(
        dispatcher
            .invoke(
                environment.clone(),
                "local-a".into(),
                request(
                    "session.prompt",
                    &fixture.root,
                    prompt(&fixture.root, "msg_local_upload", &[&unresolved]),
                ),
            )
            .await,
    );
    assert_eq!(denied.field.as_ref().map(units).as_deref(), Some("files"));
    let mut staged = String::new();
    for (index, data) in image.chunks(20_000).enumerate() {
        let last = (index + 1) * 20_000 >= image.len();
        let result: v5::SessionAttachmentUploadResult = success(
            dispatcher
                .invoke(
                    environment.clone(),
                    "local-a".into(),
                    request(
                        "session.attachment.upload",
                        &fixture.root,
                        upload(id, index as u64, (index * 20_000) as u64, last, data),
                    ),
                )
                .await,
        );
        if let Some(v5::session_attachment_upload_result::Kind::Value1(value)) = result.kind {
            staged = units(&value.uri);
        }
    }
    let denied: v5::InvalidRequestError = failure(
        dispatcher
            .invoke(
                environment.clone(),
                "local-b".into(),
                request(
                    "session.prompt",
                    &fixture.root,
                    prompt(&fixture.root, "msg_local_upload", &[&staged]),
                ),
            )
            .await,
    );
    assert_eq!(
        units(&denied.message),
        "Attachment upload is unavailable or incomplete"
    );
    assert_eq!(denied.field.as_ref().map(units).as_deref(), Some("files"));
    let session = session::Id::new(fixture.root.as_str()).unwrap();
    assert!(
        world()
            .core
            .sessions
            .pending_list(&session)
            .unwrap()
            .is_empty()
    );
    let admitted: v5::SessionPromptResult = success(
        dispatcher
            .invoke(
                environment.clone(),
                "local-a".into(),
                request(
                    "session.prompt",
                    &fixture.root,
                    prompt(&fixture.root, "msg_local_upload", &[&staged]),
                ),
            )
            .await,
    );
    environment.uploads.clear_connection("local-a");
    let retried: v5::SessionPromptResult = success(
        dispatcher
            .invoke(
                environment.clone(),
                "local-reconnected".into(),
                request(
                    "session.prompt",
                    &fixture.root,
                    prompt(&fixture.root, "msg_local_upload", &[&staged]),
                ),
            )
            .await,
    );
    assert_eq!(retried, admitted);
    assert_eq!(units(&admitted.data.id), "msg_local_upload");
    assert_eq!(
        admitted.data.r#type,
        v5::SessionAdmissionReceiptType::User as i32
    );
    assert_eq!(
        admitted.data.delivery,
        v5::SessionAdmissionReceiptDelivery::Queue as i32
    );
    assert_eq!(
        world().core.sessions.pending_list(&session).unwrap().len(),
        1
    );
    let files = files(&pending(&environment, &fixture.root, "msg_local_upload").await);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].1, "image/png");
    assert_eq!(read(&environment, &fixture.root, &files[0].0).await, image);
    fixture.close().await;
}

#[compio::test]
async fn local_socket_admits_an_oversized_png_with_text() {
    let fixture = Fixture::new().await;
    let environment = fixture.environment(true);
    let server = support::start(environment.services.clone(), standard().unwrap()).await;
    let mut client = support::Client::open(server.address(), &[]).await.unwrap();
    let image = oversized_png();
    let id = "4b4e28ba-2fa1-4d3b-9b5a-3f2b8f6c9d10";
    let mut staged = String::new();
    for (index, data) in image.chunks(21_000).enumerate() {
        let last = (index + 1) * 21_000 >= image.len();
        let request: v5::SessionAttachmentUploadRequest = decode_strict(&upload(
            id,
            index as u64,
            (index * 21_000) as u64,
            last,
            data,
        ))
        .unwrap();
        let result: v5::SessionAttachmentUploadResult = support::wire::ask(
            &mut client,
            "session.attachment.upload",
            session_scope(&fixture.root),
            request,
        )
        .await;
        if let Some(v5::session_attachment_upload_result::Kind::Value1(value)) = result.kind {
            staged = units(&value.uri);
        }
    }
    assert_eq!(staged, format!("ycoding-upload://{id}"));
    let request: v5::SessionPromptRequest =
        decode_strict(&prompt(&fixture.root, "msg_socket_png", &[&staged])).unwrap();
    let admitted: v5::SessionPromptResult = support::wire::ask(
        &mut client,
        "session.prompt",
        session_scope(&fixture.root),
        request,
    )
    .await;
    assert_eq!(units(&admitted.data.id), "msg_socket_png");
    let projected = pending(&environment, &fixture.root, "msg_socket_png").await;
    assert_eq!(units(&projected.data.text), "see attachments");
    let files = files(&projected);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].1, "image/png");
    assert_eq!(read(&environment, &fixture.root, &files[0].0).await, image);
    drop(client);
    server.shutdown().await.unwrap();
}

#[compio::test]
async fn native_client_stages_multiple_files_and_admits_large_text_once() {
    use ycoding_client::{Client, Domain, Endpoint, Scope};
    use ycoding_protocol::{domain_json, limits};
    let fixture = Fixture::new().await;
    let environment = fixture.environment(true);
    let server = support::start(environment.services.clone(), standard().unwrap()).await;
    let client =
        Client::connect(Endpoint::explicit(&format!("http://{}", server.address()), None).unwrap())
            .await
            .unwrap();
    let image = oversized_png();
    let pdf = [b"%PDF-1.4\n".as_slice(), &vec![b'x'; 50_000]].concat();
    let long_text = "synthetic text ".repeat(5_000);
    let mut uris = Vec::new();
    for (id, data) in [
        ("4b4e28ba-2fa1-4d3b-9b5a-3f2b8f6c9d10", &image),
        ("5b4e28ba-2fa1-4d3b-9b5a-3f2b8f6c9d10", &pdf),
        (
            "6b4e28ba-2fa1-4d3b-9b5a-3f2b8f6c9d10",
            &long_text.as_bytes().to_vec(),
        ),
    ] {
        for (index, bytes) in data.chunks(21_000).enumerate() {
            let last = (index + 1) * 21_000 >= data.len();
            let request = domain_json::decode(
                "ycoding.v5.session_attachment_upload_Request",
                &upload(id, index as u64, (index * 21_000) as u64, last, bytes),
            )
            .unwrap();
            let value = client
                .call(
                    "session.attachment.upload",
                    Scope::Session(fixture.root.clone()),
                    request,
                )
                .await
                .unwrap();
            let encoded = domain_json::encode(
                "ycoding.v5.session_attachment_upload_Result",
                &value,
                limits::INLINE_BODY_BYTES as usize,
            )
            .unwrap();
            let result: v5::SessionAttachmentUploadResult = decode_strict(&encoded).unwrap();
            if let Some(v5::session_attachment_upload_result::Kind::Value1(value)) = result.kind {
                uris.push(units(&value.uri));
            }
        }
    }
    assert_eq!(uris.len(), 3);
    let mut request: v5::SessionPromptRequest = decode_strict(&prompt(
        &fixture.root,
        "msg_native_multi",
        &[&uris[0], &uris[1]],
    ))
    .unwrap();
    request.payload.text = text("");
    let mut input = domain_json::decode(
        "ycoding.v5.session_prompt_Request",
        &request.encode_to_vec(),
    )
    .unwrap();
    let Domain::Object(fields) = &mut input else {
        panic!("request object")
    };
    let Domain::Object(payload) = &mut fields
        .iter_mut()
        .find(|(key, _)| key == &"payload".encode_utf16().collect::<Vec<_>>())
        .unwrap()
        .1
    else {
        panic!("payload object")
    };
    payload.push((
        "textUpload".encode_utf16().collect(),
        Domain::Text(uris[2].encode_utf16().collect()),
    ));
    let mut invalid = input.clone();
    let Domain::Object(fields) = &mut invalid else {
        panic!("request object")
    };
    let Domain::Object(payload) = &mut fields
        .iter_mut()
        .find(|(key, _)| key == &"payload".encode_utf16().collect::<Vec<_>>())
        .unwrap()
        .1
    else {
        panic!("payload object")
    };
    payload
        .iter_mut()
        .find(|(key, _)| key == &"textUpload".encode_utf16().collect::<Vec<_>>())
        .unwrap()
        .1 = Domain::Text(uris[0].encode_utf16().collect());
    assert!(
        client
            .call(
                "session.prompt",
                Scope::Session(fixture.root.clone()),
                invalid
            )
            .await
            .is_err()
    );
    assert!(
        world()
            .core
            .sessions
            .pending_list(&session::Id::new(fixture.root.as_str()).unwrap())
            .unwrap()
            .is_empty()
    );
    let admitted = client
        .call(
            "session.prompt",
            Scope::Session(fixture.root.clone()),
            input.clone(),
        )
        .await
        .unwrap();
    client.shutdown().await.unwrap();
    let client =
        Client::connect(Endpoint::explicit(&format!("http://{}", server.address()), None).unwrap())
            .await
            .unwrap();
    let retried = client
        .call(
            "session.prompt",
            Scope::Session(fixture.root.clone()),
            input,
        )
        .await
        .unwrap();
    assert_eq!(admitted, retried);
    let encoded = domain_json::encode(
        "ycoding.v5.session_prompt_Result",
        &admitted,
        limits::INLINE_BODY_BYTES as usize,
    )
    .unwrap();
    assert!(
        encoded.len() < 256,
        "admission is a small content-free receipt"
    );
    let result: v5::SessionPromptResult = decode_strict(&encoded).unwrap();
    assert_eq!(units(&result.data.id), "msg_native_multi");
    assert_eq!(
        result.data.r#type,
        v5::SessionAdmissionReceiptType::User as i32
    );
    assert_eq!(
        result.data.delivery,
        v5::SessionAdmissionReceiptDelivery::Queue as i32
    );
    let projected = client
        .call(
            "session.pending.list",
            ycoding_client::Scope::Session(fixture.root.clone()),
            domain_json::decode(
                "ycoding.v5.session_pending_list_Request",
                &v5::SessionPendingListRequest {
                    include_edit_revision: None,
                    params: v5::SessionPendingListRequestParams {
                        session_id: text(&fixture.root),
                    },
                }
                .encode_to_vec(),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let projected = domain_json::encode(
        "ycoding.v5.session_pending_list_Result",
        &projected,
        limits::BULK_MESSAGE_BYTES as usize,
    )
    .unwrap();
    assert!(projected.len() > limits::INLINE_BODY_BYTES as usize);
    let projected: v5::SessionPendingListResult = decode_strict(&projected).unwrap();
    let Some(v5::session_pending_info::Kind::Value1(projected)) = &projected.data.items[0].kind
    else {
        panic!("pending prompt")
    };
    assert_eq!(units(&projected.data.text), long_text);
    let stored = files(projected);
    assert_eq!(stored.len(), 2);
    assert_eq!(read(&environment, &fixture.root, &stored[0].0).await, image);
    assert_eq!(read(&environment, &fixture.root, &stored[1].0).await, pdf);
    assert_eq!(
        world()
            .core
            .sessions
            .pending_list(&session::Id::new(fixture.root.as_str()).unwrap())
            .unwrap()
            .len(),
        1
    );
    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
    fixture.close().await;
}

#[compio::test]
async fn local_prompts_materialize_files_ranges_directories_data_urls_and_managed_uris_once() {
    let fixture = Fixture::new().await;
    let environment = fixture.environment(true);
    let dispatcher = standard().unwrap();
    fs::write(fixture.path.join("notes.txt"), "one\ntwo\nthree").unwrap();
    fs::create_dir_all(fixture.path.join("folder/zeta")).unwrap();
    fs::write(fixture.path.join("folder/beta.txt"), "b").unwrap();
    fs::write(fixture.path.join("folder/Alpha.txt"), "a").unwrap();
    let image = include_bytes!("../../core/src/resources/image/small.png");
    fs::write(fixture.path.join("small.png"), image).unwrap();
    let outside = fixture.path.with_extension("outside.txt");
    fs::write(&outside, "outside the Location").unwrap();
    let notes = format!("{}?start=2&end=3", uri(&fixture.path.join("notes.txt")));
    let folder = uri(&fixture.path.join("folder"));
    let picture = uri(&fixture.path.join("small.png"));
    let outside_uri = uri(&outside);
    let admitted: v5::SessionPromptResult = success(
        dispatcher
            .invoke(
                environment.clone(),
                "local".into(),
                request(
                    "session.prompt",
                    &fixture.root,
                    prompt(
                        &fixture.root,
                        "msg_attachments_local",
                        &[
                            &notes,
                            &folder,
                            "data:text/plain;base64,aGVsbG8gZGF0YQ==",
                            "data:,a%20b",
                            &picture,
                            &outside_uri,
                        ],
                    ),
                ),
            )
            .await,
    );
    assert_eq!(units(&admitted.data.id), "msg_attachments_local");
    let materialized = files(&pending(&environment, &fixture.root, "msg_attachments_local").await);
    let shape = materialized
        .iter()
        .map(|(_, mime, name)| (mime.as_str(), name.as_deref()))
        .collect::<Vec<_>>();
    let outside_name = outside.file_name().unwrap().to_str().unwrap().to_owned();
    assert_eq!(
        shape,
        [
            ("text/plain", Some("notes.txt")),
            ("application/x-directory", Some("folder")),
            ("text/plain", None),
            ("text/plain", None),
            ("image/png", Some("small.png")),
            ("text/plain", Some(outside_name.as_str())),
        ]
    );
    let mut bytes = Vec::new();
    for (digest, _, _) in &materialized {
        bytes.push(read(&environment, &fixture.root, digest).await);
    }
    assert_eq!(
        bytes,
        [
            b"two\nthree".to_vec(),
            b"zeta/\nAlpha.txt\nbeta.txt".to_vec(),
            b"hello data".to_vec(),
            b"a b".to_vec(),
            image.to_vec(),
            b"outside the Location".to_vec(),
        ]
    );
    let stored = managed_files(&fixture);
    let retried: v5::SessionPromptResult = success(
        dispatcher
            .invoke(
                environment.clone(),
                "local".into(),
                request(
                    "session.prompt",
                    &fixture.root,
                    prompt(
                        &fixture.root,
                        "msg_attachments_local",
                        &["data:,a retried attachment"],
                    ),
                ),
            )
            .await,
    );
    assert_eq!(retried, admitted, "the first admission owns the input ID");
    assert_eq!(managed_files(&fixture), stored, "a retry imports nothing");
    let reused_uri = format!("ycoding-attachment://sha256/{}", materialized[0].0);
    let reused: v5::SessionPromptResult = success(
        dispatcher
            .invoke(
                environment.clone(),
                "local".into(),
                request(
                    "session.prompt",
                    &fixture.other,
                    prompt(&fixture.other, "msg_attachments_reused", &[&reused_uri]),
                ),
            )
            .await,
    );
    assert_eq!(units(&reused.data.id), "msg_attachments_reused");
    assert_eq!(
        files(&pending(&environment, &fixture.other, "msg_attachments_reused").await),
        [(materialized[0].0.clone(), "text/plain".into(), None)]
    );
    assert_eq!(
        read(&environment, &fixture.other, &materialized[0].0).await,
        b"two\nthree"
    );
    fs::remove_file(outside).unwrap();
    fixture.close().await;
}

#[compio::test]
async fn local_prompt_attachment_failures_are_typed_file_errors_that_admit_nothing() {
    let fixture = Fixture::new().await;
    let environment = fixture.environment(true);
    let dispatcher = standard().unwrap();
    fs::write(
        fixture.path.join("large.bin"),
        vec![b'x'; attachment_store::MAX_BYTES + 1],
    )
    .unwrap();
    let missing = uri(&fixture.path.join("missing.txt"));
    let large = uri(&fixture.path.join("large.bin"));
    let unknown = format!("ycoding-attachment://sha256/{}", "0".repeat(64));
    for (index, (attachment, message)) in [
        (
            missing.clone(),
            format!("Unable to read attachment: {missing}"),
        ),
        (
            large.clone(),
            format!("Attachment exceeds the 20971520 byte limit: {large}"),
        ),
        (
            "https://example.com/x".into(),
            "Unsupported attachment URI: https://example.com/x".into(),
        ),
        (
            "data:text/plain;base64,aGk".into(),
            "Invalid attachment data URL".into(),
        ),
        (
            "file:///dev/null".into(),
            "Attachment is not a file: file:///dev/null".into(),
        ),
        (unknown, "Unable to access managed attachment".into()),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("msg_attachments_failed_{index}");
        let error: v5::InvalidRequestError = failure(
            dispatcher
                .invoke(
                    environment.clone(),
                    "local".into(),
                    request(
                        "session.prompt",
                        &fixture.root,
                        prompt(&fixture.root, &id, &[&attachment]),
                    ),
                )
                .await,
        );
        assert_eq!(units(&error.message), message);
        assert_eq!(error.field.as_ref().map(units).as_deref(), Some("files"));
        assert!(
            world()
                .core
                .sessions
                .pending(
                    &ycoding_core::ycoding_schema::session_message::Id::new(id.as_str()).unwrap()
                )
                .unwrap()
                .is_none()
        );
    }
    fixture.close().await;
}

#[compio::test]
async fn remote_prompts_attach_location_files_catalog_references_and_their_own_uploads_only() {
    let mut fixture = Fixture::new().await;
    let outside = fixture.path.with_extension("referenced.txt");
    fs::write(&outside, "referenced outside").unwrap();
    let unlisted = fixture.path.with_extension("unlisted.txt");
    fs::write(&unlisted, "not in the catalog").unwrap();
    fixture.catalogs.references = ycoding_core::resources::domain_state::DomainState::new(
        reference::Service::from_infos(vec![
            ycoding_core::ycoding_schema::reference::Info::decode(
                &parse_json(&format!(
                    r#"{{"name":"guide","path":"{}","source":{{"type":"local","path":"{}"}}}}"#,
                    outside.display(),
                    outside.display()
                ))
                .unwrap(),
            )
            .unwrap(),
        ]),
    );
    fs::write(fixture.path.join("inside.txt"), "inside the Location").unwrap();
    let environment = fixture.environment(true);
    let dispatcher = standard().unwrap();
    let id = "1b4e28ba-2fa1-4d3b-9b5a-3f2b8f6c9d10";
    let first: v5::SessionAttachmentUploadResult = success(
        dispatcher
            .invoke_remote(
                environment.clone(),
                "remote-a".into(),
                &peer(),
                request(
                    "session.attachment.upload",
                    &fixture.root,
                    upload(id, 0, 0, false, b"uploaded "),
                ),
            )
            .await,
    );
    assert_eq!(
        first.kind,
        Some(v5::session_attachment_upload_result::Kind::Value2(
            v5::SessionAttachmentUploadResultValue2 { received: 9 }
        ))
    );
    let order: v5::ConnectorError = failure(
        dispatcher
            .invoke_remote(
                environment.clone(),
                "remote-a".into(),
                &peer(),
                request(
                    "session.attachment.upload",
                    &fixture.root,
                    upload(id, 2, 9, true, b"bytes"),
                ),
            )
            .await,
    );
    assert_eq!(order.code, 1);
    let last: v5::SessionAttachmentUploadResult = success(
        dispatcher
            .invoke_remote(
                environment.clone(),
                "remote-a".into(),
                &peer(),
                request(
                    "session.attachment.upload",
                    &fixture.root,
                    upload(id, 1, 9, true, b"bytes"),
                ),
            )
            .await,
    );
    let Some(v5::session_attachment_upload_result::Kind::Value1(uploaded)) = last.kind else {
        panic!("the last chunk returns the upload reference");
    };
    let uploaded = units(&uploaded.uri);
    assert_eq!(uploaded, format!("ycoding-upload://{id}"));
    assert_eq!(environment.uploads.retained(), (1, 14));
    for (chunk, code) in [
        (upload("not-a-uuid", 0, 0, true, b"x"), 1),
        (
            upload("2b4e28ba-2fa1-4d3b-9b5a-3f2b8f6c9d10", 1, 0, true, b"x"),
            1,
        ),
    ] {
        let error: v5::ConnectorError = failure(
            dispatcher
                .invoke_remote(
                    environment.clone(),
                    "remote-a".into(),
                    &peer(),
                    request("session.attachment.upload", &fixture.root, chunk),
                )
                .await,
        );
        assert_eq!(error.code, code);
    }
    let local_upload: v5::SessionAttachmentUploadResult = success(
        dispatcher
            .invoke(
                environment.clone(),
                "local".into(),
                request(
                    "session.attachment.upload",
                    &fixture.root,
                    upload(id, 0, 0, true, b"x"),
                ),
            )
            .await,
    );
    assert!(matches!(
        local_upload.kind,
        Some(v5::session_attachment_upload_result::Kind::Value1(_))
    ));
    environment.uploads.clear_connection("local");
    let inside = uri(&fixture.path.join("inside.txt"));
    let referenced = uri(&outside);
    let admitted: v5::SessionPromptResult = success(
        dispatcher
            .invoke_remote(
                environment.clone(),
                "remote-a".into(),
                &peer(),
                request(
                    "session.prompt",
                    &fixture.root,
                    prompt(
                        &fixture.root,
                        "msg_attachments_remote",
                        &[&uploaded, &inside, &referenced],
                    ),
                ),
            )
            .await,
    );
    assert_eq!(units(&admitted.data.id), "msg_attachments_remote");
    let mut bytes = Vec::new();
    let projected = pending(&environment, &fixture.root, "msg_attachments_remote").await;
    for (digest, _, _) in files(&projected) {
        bytes.push(read(&environment, &fixture.root, &digest).await);
    }
    assert_eq!(
        bytes,
        [
            b"uploaded bytes".to_vec(),
            b"inside the Location".to_vec(),
            b"referenced outside".to_vec(),
        ]
    );
    let unlisted = uri(&unlisted);
    let managed = format!("ycoding-attachment://sha256/{}", files(&projected)[0].0);
    let unstaged = "ycoding-upload://3b4e28ba-2fa1-4d3b-9b5a-3f2b8f6c9d10".to_owned();
    let outside = "Attachment is outside the Session Location and current catalog";
    let unavailable = "Attachment upload is unavailable or incomplete";
    for (index, (connection, session, attachment, message)) in [
        ("remote-b", &fixture.root, uploaded.as_str(), unavailable),
        ("remote-a", &fixture.other, uploaded.as_str(), unavailable),
        ("remote-a", &fixture.root, unstaged.as_str(), unavailable),
        ("remote-a", &fixture.root, unlisted.as_str(), outside),
        ("remote-a", &fixture.root, "data:,inline", outside),
        ("remote-a", &fixture.root, managed.as_str(), outside),
    ]
    .into_iter()
    .enumerate()
    {
        let error: v5::InvalidRequestError = failure(
            dispatcher
                .invoke_remote(
                    environment.clone(),
                    connection.into(),
                    &peer(),
                    request(
                        "session.prompt",
                        session,
                        prompt(
                            session,
                            &format!("msg_attachments_refused_{index}"),
                            &[attachment],
                        ),
                    ),
                )
                .await,
        );
        assert_eq!(units(&error.message), message, "{attachment}");
        assert_eq!(
            error.field.as_ref().map(units).as_deref(),
            (message == unavailable).then_some("files"),
            "{attachment}"
        );
    }
    let local: v5::InvalidRequestError = failure(
        dispatcher
            .invoke(
                environment.clone(),
                "local".into(),
                request(
                    "session.prompt",
                    &fixture.root,
                    prompt(&fixture.root, "msg_attachments_refused_local", &[&uploaded]),
                ),
            )
            .await,
    );
    assert_eq!(
        units(&local.message),
        "Attachment upload is unavailable or incomplete"
    );
    assert_eq!(local.field.as_ref().map(units).as_deref(), Some("files"));
    assert_eq!(
        environment.uploads.retained(),
        (1, 14),
        "admission keeps the staged upload"
    );
    assert!(
        world()
            .core
            .sessions
            .pending_list(&session::Id::new(fixture.root.as_str()).unwrap())
            .unwrap()
            .iter()
            .all(|pending| !pending
                .id
                .as_str()
                .unwrap()
                .starts_with("msg_attachments_refused"))
    );
    assert!(
        world()
            .core
            .sessions
            .pending_list(&session::Id::new(fixture.other.as_str()).unwrap())
            .unwrap()
            .iter()
            .all(|pending| !pending
                .id
                .as_str()
                .unwrap()
                .starts_with("msg_attachments_refused"))
    );
    fs::remove_file(fixture.path.with_extension("referenced.txt")).unwrap();
    fs::remove_file(fixture.path.with_extension("unlisted.txt")).unwrap();
    fixture.close().await;
}
