mod support;

use prost::{Message, Name};
use std::sync::Arc;
use support::*;
use ycoding_core::{
    session::{
        execution::{Execution, Locations, Runner},
        run_coordinator,
        store::Service,
    },
    ycoding_schema::parse_json,
    ycoding_store::{Error, Metadata, Options, Store, project, session},
};
use ycoding_protocol::v5;
use ycoding_runtime::{Core, LocalAuth, standard};

struct NoRunner;

impl Locations for NoRunner {
    fn get(
        &self,
        _: &ycoding_core::ycoding_schema::session::Info,
    ) -> Result<Arc<dyn Runner>, run_coordinator::Error> {
        Err(run_coordinator::Error::Closed)
    }
}

fn request(id: &str) -> Vec<u8> {
    v5::SessionSnapshotRequest {
        params: v5::SessionSnapshotRequestParams {
            session_id: text(id),
        },
        query: v5::SessionSnapshotQuery {
            limit: Some(100),
            before: None,
            known_head: None,
            transcript: None,
            ..Default::default()
        },
    }
    .encode_to_vec()
}

#[compio::test]
async fn fenced_store_is_unavailable_not_empty_and_reopening_preserves_history() {
    let root = std::env::var_os("YCODING_TEST_TASK_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let directory = root.join(format!("history-store-fence-{}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    let path = directory.join("history.redb");
    let store =
        Store::initialize(&path, Options::core(), CATALOG, Metadata::new([9; 16], 1)).unwrap();
    store
        .submit(|tx| {
            project::ProjectTable::insert(
                tx,
                &project::Project {
                    id: "prj_one".into(),
                    worktree: "/project".into(),
                    vcs: None,
                    name: None,
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    time_created: 1,
                    time_updated: 1,
                    time_initialized: None,
                    sandboxes: vec![],
                    commands: None,
                },
            )?;
            for id in ["ses_fence_history", "ses_fence_empty"] {
                session::SessionTable::insert(tx, &record(id))?;
            }
            session::MessageTable::insert(
                tx,
                &session::Message {
                    id: "msg_fence_history".into(),
                    session_id: "ses_fence_history".into(),
                    type_: "synthetic".into(),
                    seq: 1,
                    time_created: 1,
                    time_updated: 1,
                    data: parse_json(r#"{"text":"preserved history","time":{"created":1}}"#)
                        .unwrap(),
                },
            )?;
            session::reserve_sequence(tx, &"ses_fence_history".into(), 1)?;
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    let client = store.client();
    let sessions = Service::new(client.clone());
    let original = sessions
        .transcript(&ycoding_core::ycoding_schema::session::Id::new("ses_fence_history").unwrap())
        .unwrap();
    let execution = Execution::install(
        Service::new(client.clone()),
        Arc::new(NoRunner),
        ycoding_core::job::Jobs::new(),
        None,
    )
    .unwrap();
    let generation = ycoding_core::generation_activity::Service::new(0, 0);
    let mut config = configuration();
    config.snapshots.data = directory.join("snapshots");
    let core = Core::new(
        client.clone(),
        execution,
        config,
        generation,
        directory.clone(),
    );
    let mut services = services(LocalAuth::disabled(), false);
    services.core = Some(core);
    let server = start(services, standard().unwrap()).await;
    let mut peer = Client::open(server.address(), &[]).await.unwrap();
    let mut original_pages = Vec::new();
    for (id, expected) in [("ses_fence_history", 1), ("ses_fence_empty", 0)] {
        let result: v5::SessionSnapshotResult = success(
            peer.call("session.snapshot", session_scope(id), request(id))
                .await,
        );
        assert_eq!(result.data.messages.items.len(), expected);
        original_pages.push(result.data.messages);
    }
    let failure = client
        .submit(|_| -> Result<(), Error> { panic!("synthetic writer failure") })
        .unwrap()
        .wait();
    assert!(matches!(failure, Err(Error::WriterPanicked)));
    for id in ["ses_fence_history", "ses_fence_empty"] {
        let payload = rejected(
            peer.call("session.snapshot", session_scope(id), request(id))
                .await,
        );
        assert!(
            operation("session.snapshot")
                .error_types
                .contains(&payload.type_name)
        );
        assert_eq!(payload.type_name, v5::InvalidRequestError::full_name());
        let error = v5::InvalidRequestError::decode(payload.payload.as_slice()).unwrap();
        assert_eq!(units(&error.message), "Session store writer is fenced");
        assert_eq!(units(error.kind.as_ref().unwrap()), "unavailable");
    }
    server.shutdown().await.unwrap();
    store.shutdown().unwrap();
    let reopened = Store::open(&path, Options::core(), CATALOG).unwrap();
    let sessions = Service::new(reopened.client());
    let history = sessions
        .transcript(&ycoding_core::ycoding_schema::session::Id::new("ses_fence_history").unwrap())
        .unwrap();
    assert_eq!(history, original);
    let empty = sessions
        .transcript(&ycoding_core::ycoding_schema::session::Id::new("ses_fence_empty").unwrap())
        .unwrap();
    assert!(empty.is_empty());
    let mut config = configuration();
    config.snapshots.data = directory.join("snapshots");
    let core = Core::new(
        reopened.client(),
        execution,
        config,
        ycoding_core::generation_activity::Service::new(0, 0),
        directory.clone(),
    );
    let mut services = support::services(LocalAuth::disabled(), false);
    services.core = Some(core);
    let server = start(services, standard().unwrap()).await;
    let mut peer = Client::open(server.address(), &[]).await.unwrap();
    for (id, original_page) in ["ses_fence_history", "ses_fence_empty"]
        .into_iter()
        .zip(original_pages)
    {
        let result: v5::SessionSnapshotResult = success(
            peer.call("session.snapshot", session_scope(id), request(id))
                .await,
        );
        assert_eq!(result.data.messages, original_page);
    }
    server.shutdown().await.unwrap();
    reopened.shutdown().unwrap();
    std::fs::remove_dir_all(directory).unwrap();
}
