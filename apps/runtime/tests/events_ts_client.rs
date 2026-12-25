mod support;

use std::time::Duration;
use support::ts_worker::*;
use support::*;
use ycoding_core::exec::timeout;
use ycoding_protocol::{connection::Budgets, v5};
use ycoding_runtime::{LocalAuth, standard};

#[compio::test]
async fn a_stalled_typescript_client_resumes_from_the_durable_cursor_after_overflow() {
    timeout(Duration::from_secs(85), async {
        let mut configured = services(LocalAuth::disabled(), true);
        configured.budgets = Budgets {
            event_queue_count: 16,
            ..Budgets::default()
        };
        let server = start(configured, standard().unwrap()).await;
        let id = ycoding_core::ycoding_schema::session::Id::new(SESSION).unwrap();
        world().core.locations.session_async(&id).await.unwrap();
        let baseline = world().core.events.subscribers();
        let mut child = Worker::spawn(
            "events-ts-client.ts",
            &[&format!("http://{}", server.address())],
        );

        child.phase("subscribed", Duration::from_secs(30)).await;
        subscribers_settle_at(baseline + 2).await;
        child.phase("cursor", Duration::from_secs(30)).await;
        child.phase("stalling", Duration::from_secs(30)).await;

        for index in 0..FLOOD {
            world().core.events.publish(interaction(index));
            if index == 15 {
                ycoding_core::exec::sleep(Duration::from_millis(50)).await;
            }
        }
        subscribers_settle_at(baseline).await;

        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let _: v5::SessionPromptResult = success(
            client
                .call(
                    "session.prompt",
                    session_scope(SESSION),
                    prompt_request("msg_tsgap_2"),
                )
                .await,
        );

        let ended = child.phase("ended", Duration::from_secs(40)).await;
        assert!(ended.contains(r#""state":"established""#), "{ended}");
        child.phase("resumed", Duration::from_secs(40)).await;
        let done = child.phase("done", Duration::from_secs(40)).await;
        assert!(
            done.contains(r#""ok":true"#) && done.contains(r#""state":"established""#),
            "{done}\nreported: {:#?}\nstderr {:#?}",
            child.seen,
            child.stderr.lock().unwrap()
        );
        println!("ts child reported: {:#?}", child.seen);

        child.child.kill().ok();
        server.shutdown().await.unwrap();
    })
    .await
    .expect("test exceeded its time bound");
}
