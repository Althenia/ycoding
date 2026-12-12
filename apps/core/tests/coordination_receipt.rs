use ycoding_store::{KeyPart, tuple_key};

#[allow(dead_code)]
#[path = "session_support/coordination_admission.rs"]
mod support;
use support::{fixture, id, quiesce, send, send_to, trace};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pruned_project_input_preserves_retry_identity_without_retaining_its_payload() {
    let fixture = fixture(["ses_alpha", "ses_beta"]).await;
    fixture.coordination.activate(&fixture.group.id).unwrap();
    let runtime = fixture.runtime();
    let master = id("ses_master");
    let alpha = id("ses_alpha");
    let first = runtime
        .send(&master, send("Private project request 🦀", "msg_receipt"))
        .await
        .unwrap();
    assert!(!first.reconciled);
    quiesce(fixture.execution, &alpha).await;
    assert!(fixture.sessions.pending_list(&alpha).unwrap().is_empty());
    let events = fixture
        .sessions
        .log(&alpha, None, 100)
        .unwrap()
        .events
        .into_iter()
        .filter(|entry| entry.event.0.event_type.as_str() == Some("session.input.admitted"))
        .map(|entry| entry.event.0.id.as_lossless().clone())
        .collect::<Vec<_>>();
    assert_eq!(events.len(), 1);
    fixture
        .store
        .client()
        .submit(move |tx| {
            for event in events {
                tx.delete::<ycoding_store::session::EventTable>(&tuple_key(&[KeyPart::String(
                    &event,
                )]))?;
            }
            tx.delete::<ycoding_store::session::MessageTable>(&tuple_key(&[KeyPart::String(
                &"msg_receipt".into(),
            )]))?;
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let retried = fixture
        .runtime()
        .send(&master, send("Private project request 🦀", "msg_receipt"))
        .await;
    assert!(
        retried.as_ref().is_ok_and(|result| result.reconciled),
        "a prepared admission must reconcile after payload retirement: {retried:?}"
    );
    assert_eq!(retried.unwrap().message_id, first.message_id);
    assert!(
        fixture
            .runtime()
            .send(&master, send("Different project request", "msg_receipt"))
            .await
            .is_err()
    );
    assert!(
        fixture
            .runtime()
            .send(
                &master,
                send_to("ses_beta", "Private project request 🦀", "msg_receipt"),
            )
            .await
            .is_err()
    );
    quiesce(fixture.execution, &alpha).await;
    assert!(fixture.sessions.pending_list(&alpha).unwrap().is_empty());
    assert!(
        trace(&fixture.sessions, &alpha)
            .iter()
            .all(|event| !event.starts_with("admitted:"))
    );
}
