mod connector_support;
mod remote_derived_support;
mod support;

use remote_derived_support::{Fixture, world};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use support::wire::{ask, refuse};
use support::{Client, session_scope, text, units};
use ycoding_core::ycoding_store::DISK_RESERVE_BYTES;
use ycoding_protocol::v5;

fn prompt(session: &str, id: &str) -> v5::SessionPromptRequest {
    v5::SessionPromptRequest {
        params: v5::SessionPromptRequestParams {
            session_id: text(session),
        },
        payload: v5::SessionPromptRequestPayload {
            id: Some(text(id)),
            text: text("kept for later"),
            text_upload: None,
            files: None,
            agents: None,
            metadata: None,
            delivery: Some(v5::SessionPromptRequestPayloadDelivery::Steer as i32),
            resume: Some(false),
        },
    }
}

#[compio::test]
async fn a_full_disk_refuses_the_prompt_with_the_reason_until_space_is_free() {
    let fixture = Fixture::new().await;
    let free = Arc::new(AtomicU64::new(DISK_RESERVE_BYTES - 1));
    let reading = free.clone();
    world()
        .store
        .require_free_space(move || Some(reading.load(Ordering::SeqCst)));
    let server = support::start(
        fixture.environment(true).services.clone(),
        ycoding_runtime::standard().unwrap(),
    )
    .await;
    let mut client = Client::open(server.address(), &[]).await.unwrap();
    let session = fixture.root.clone();

    let refused: v5::InvalidRequestError = refuse(
        &mut client,
        "session.prompt",
        session_scope(&session),
        prompt(&session, "msg_full_disk"),
    )
    .await;
    assert_eq!(
        units(&refused.message),
        "Not sent: less than 256 MB free on this disk. Free some space, then send again."
    );
    assert!(!world().store.is_fenced());
    let id = ycoding_core::ycoding_schema::session::Id::new(session.as_str()).unwrap();
    let message = ycoding_core::ycoding_schema::session_message::Id::new("msg_full_disk").unwrap();
    assert!(
        ycoding_core::session::store::Service::new(world().store.clone())
            .admission(&id, &message, "user")
            .unwrap()
            .is_none()
    );

    free.store(DISK_RESERVE_BYTES, Ordering::SeqCst);
    let admitted: v5::SessionPromptResult = ask(
        &mut client,
        "session.prompt",
        session_scope(&session),
        prompt(&session, "msg_full_disk"),
    )
    .await;
    assert_eq!(units(&admitted.data.id), "msg_full_disk");
    fixture.close().await;
}
