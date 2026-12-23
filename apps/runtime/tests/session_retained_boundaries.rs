mod support;

#[path = "../../core/tests/session_support/checkpoint.rs"]
mod checkpoint;

use support::{wire::*, *};
use ycoding_core::session::store::Service;
use ycoding_protocol::v5;

#[compio::test]
async fn v5_fork_and_revert_roundtrip_history_pruned_error() {
    let store = world().store.clone();
    let sessions = Service::new(store.clone());
    let scenario = checkpoint::scenario(&store, &sessions, "ses_pruned_socket", 1).await;
    sessions
        .prune_compacted(&scenario.session, 2, Vec::new)
        .await
        .unwrap();
    let before = sessions.transcript(&scenario.session).unwrap();
    let admissions = sessions
        .log(&scenario.session, None, 512)
        .unwrap()
        .events
        .iter()
        .filter(|entry| entry.event.0.event_type.as_str() == Some("session.input.admitted"))
        .count();
    let (server, mut client) = open().await;
    let receipt: v5::SessionPromptResult = ask(
        &mut client,
        "session.prompt",
        session_scope("ses_pruned_socket"),
        v5::SessionPromptRequest {
            params: v5::SessionPromptRequestParams {
                session_id: text("ses_pruned_socket"),
            },
            payload: v5::SessionPromptRequestPayload {
                id: Some(text(&scenario.ids.first_user)),
                text: text("a retry after compaction"),
                text_upload: None,
                files: Some(v5::SessionPromptRequestPayloadFiles {
                    items: vec![v5::PromptInputFileAttachment {
                        uri: text("file:///missing-after-compaction.txt"),
                        name: None,
                        description: None,
                        mention: None,
                    }],
                }),
                agents: None,
                metadata: None,
                delivery: Some(v5::SessionPromptRequestPayloadDelivery::Queue as i32),
                resume: Some(false),
            },
        },
    )
    .await;
    assert_eq!(units(&receipt.data.id), scenario.ids.first_user);
    assert_eq!(units(&receipt.data.session_id), "ses_pruned_socket");
    assert_eq!(
        receipt.data.r#type,
        v5::SessionAdmissionReceiptType::User as i32
    );
    assert_eq!(
        receipt.data.delivery,
        v5::SessionAdmissionReceiptDelivery::Steer as i32
    );
    assert!(sessions.pending_list(&scenario.session).unwrap().is_empty());
    assert_eq!(sessions.transcript(&scenario.session).unwrap(), before);
    assert_eq!(
        sessions
            .log(&scenario.session, None, 512)
            .unwrap()
            .events
            .iter()
            .filter(|entry| entry.event.0.event_type.as_str() == Some("session.input.admitted"))
            .count(),
        admissions
    );
    for message in [
        &scenario.ids.first_user,
        &scenario.ids.covered_user,
        &scenario.ids.boundary,
        "msg_unknown",
    ] {
        let fork: v5::HistoryPrunedError = refuse(
            &mut client,
            "session.fork",
            session_scope("ses_pruned_socket"),
            v5::SessionForkRequest {
                params: v5::SessionForkRequestParams {
                    session_id: text("ses_pruned_socket"),
                },
                payload: v5::SessionForkRequestPayload {
                    message_id: Some(text(message)),
                },
            },
        )
        .await;
        let revert: v5::HistoryPrunedError = refuse(
            &mut client,
            "session.revert.stage",
            session_scope("ses_pruned_socket"),
            v5::SessionRevertStageRequest {
                params: v5::SessionRevertStageRequestParams {
                    session_id: text("ses_pruned_socket"),
                },
                payload: v5::SessionRevertStageRequestPayload {
                    message_id: text(message),
                    files: Some(true),
                    staged: None,
                },
            },
        )
        .await;
        assert_eq!(fork, revert);
        assert_eq!(fork.tag, 1);
        assert_eq!(units(&fork.session_id), "ses_pruned_socket");
        assert_eq!(units(&fork.message_id), *message);
        assert_eq!(
            units(&fork.message),
            format!(
                "Message {message} is not in the retained history of session ses_pruned_socket; history through the compaction checkpoint was removed"
            )
        );
        assert_eq!(sessions.transcript(&scenario.session).unwrap(), before);
        assert!(
            sessions
                .get(&scenario.session)
                .unwrap()
                .unwrap()
                .revert
                .is_none()
        );
    }
    let message = ycoding_protocol::encode_lossless(
        &"msg_".encode_utf16().chain([0xd800]).collect::<Vec<_>>(),
    );
    let fork: v5::HistoryPrunedError = refuse(
        &mut client,
        "session.fork",
        session_scope("ses_pruned_socket"),
        v5::SessionForkRequest {
            params: v5::SessionForkRequestParams {
                session_id: text("ses_pruned_socket"),
            },
            payload: v5::SessionForkRequestPayload {
                message_id: Some(message.clone()),
            },
        },
    )
    .await;
    let revert: v5::HistoryPrunedError = refuse(
        &mut client,
        "session.revert.stage",
        session_scope("ses_pruned_socket"),
        v5::SessionRevertStageRequest {
            params: v5::SessionRevertStageRequestParams {
                session_id: text("ses_pruned_socket"),
            },
            payload: v5::SessionRevertStageRequestPayload {
                message_id: message.clone(),
                files: Some(true),
                staged: None,
            },
        },
    )
    .await;
    assert_eq!(fork, revert);
    assert_eq!(fork.message_id, message);
    assert_eq!(fork.message, ycoding_protocol::encode_lossless(&"Message msg_".encode_utf16().chain([0xd800]).chain(" is not in the retained history of session ses_pruned_socket; history through the compaction checkpoint was removed".encode_utf16()).collect::<Vec<_>>()));
    assert_eq!(sessions.transcript(&scenario.session).unwrap(), before);
    assert!(
        sessions
            .get(&scenario.session)
            .unwrap()
            .unwrap()
            .revert
            .is_none()
    );
    server.shutdown().await.unwrap();
}
