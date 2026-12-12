mod support;

use std::time::{Duration, Instant};
use support::{wire::*, *};
use ycoding_core::exec::CorePool;
use ycoding_protocol::v5;

const BLOCK: Duration = Duration::from_secs(10);

#[compio::test]
async fn a_local_session_read_settles_while_that_sessions_execution_core_is_busy() {
    let pool = CorePool::new(4).unwrap();
    CorePool::install_global(pool.clone());
    let session = "ses_read_isolation";
    insert_session(session, "/loc/read-isolation", None).await;
    let (server, mut client) = open().await;
    let (entered, busy) = async_channel::bounded(1);
    let (release, released) = std::sync::mpsc::channel::<()>();
    let blocker = pool.spawn_on_core(pool.core_for_session(session), async move {
        let _ = entered.send(()).await;
        let _ = released.recv_timeout(BLOCK);
    });
    busy.recv().await.unwrap();

    let started = Instant::now();
    for _ in 0..pool.cores() {
        let read: v5::SessionGetResult = ask(
            &mut client,
            "session.get",
            session_scope(session),
            v5::SessionGetRequest {
                params: v5::SessionGetRequestParams {
                    session_id: text(session),
                },
            },
        )
        .await;
        assert_eq!(units(&read.data.id), session);
    }
    let elapsed = started.elapsed();
    release.send(()).unwrap();
    blocker.await.unwrap();

    assert!(
        elapsed < Duration::from_secs(2),
        "session.get waited {elapsed:?} behind its Session's busy execution core"
    );
    drop(client);
    server.shutdown().await.unwrap();
}
