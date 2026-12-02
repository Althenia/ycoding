use super::*;

#[tokio::test]
async fn cancellation_notifies_active_slot_and_waits_for_cleanup() {
    let sdk = Sdk {
        runtime: PathBuf::new(),
        bun: false,
        executable: PathBuf::new(),
        module: PathBuf::new(),
        sessions: Default::default(),
    };
    let id = "ses_synthetic".into();
    let slot = sdk.session(&id).await.unwrap();
    let mut cancelled = slot.cancelled.subscribe();
    let worker_slot = slot.clone();
    let (started, ready) = tokio::sync::oneshot::channel();
    let worker = tokio::spawn(async move {
        let _state = worker_slot.state.lock().await;
        started.send(()).unwrap();
        cancelled.wait_for(|cancelled| *cancelled).await.unwrap();
    });
    ready.await.unwrap();
    sdk.cancel(&id).await;
    worker.await.unwrap();
    assert!(*slot.cancelled.borrow());
    assert!(!sdk.sessions.lock().await.contains_key(&id));
    assert!(!*sdk.session(&id).await.unwrap().cancelled.borrow());
}
