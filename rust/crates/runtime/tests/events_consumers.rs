mod support;

use std::time::Duration;
use support::ts_worker::*;
use support::*;
use tokio::{sync::Mutex, time::timeout};
use ycoding_protocol::{connection::Budgets, v5};
use ycoding_runtime::{LocalAuth, standard};

static SERIAL: Mutex<()> = Mutex::const_new(());

fn survivors(ready: &str) -> usize {
    ready
        .split(r#""survivors":"#)
        .nth(1)
        .and_then(|rest| {
            rest.chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
                .parse()
                .ok()
        })
        .unwrap_or(0)
}

async fn overflow_is_a_loss_signal(script: &str) {
    let _serial = SERIAL.lock().await;
    timeout(Duration::from_secs(120), async {
        let mut configured = services(LocalAuth::disabled(), true);
        configured.budgets = Budgets {
            event_queue_count: 16,
            ..Budgets::default()
        };
        let server = start(configured, standard().unwrap()).await;
        let gap = format!(
            "msg_stall_gap_{}",
            script
                .trim_start_matches("consumers/")
                .trim_end_matches(".ts")
                .replace('-', "_")
        );
        let mut child = Worker::spawn(script, &[&format!("http://{}", server.address()), &gap]);

        let ready = child.phase("ready", Duration::from_secs(40)).await;
        let keep = survivors(&ready);
        child.phase("stalling", Duration::from_secs(40)).await;

        for index in 0..FLOOD {
            world().core.events.publish(interaction(index));
        }
        subscribers_settle_at(keep).await;

        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let _: v5::SessionPromptResult = success(
            client
                .call(
                    "session.prompt",
                    session_scope(SESSION),
                    prompt_request(&gap),
                )
                .await,
        );

        let done = child.phase("done", Duration::from_secs(60)).await;
        assert!(
            done.contains(r#""ok":true"#),
            "{done}\nreported: {:#?}\nstderr {:#?}",
            child.seen,
            child.stderr.lock().unwrap()
        );
        println!("ts consumer reported: {:#?}", child.seen);

        child.child.kill().await.ok();
        server.shutdown().await.unwrap();
    })
    .await
    .expect("test exceeded its time bound");
}

macro_rules! consumer {
    ($name:ident, $script:literal) => {
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn $name() {
            overflow_is_a_loss_signal($script).await;
        }
    };
}

consumer!(
    cli_decision_follow_resumes_once_from_its_cursor,
    "consumers/decision-follow.ts"
);
consumer!(
    cli_decision_watch_resumes_once_from_its_cursor,
    "consumers/decision-watch.ts"
);
consumer!(
    desktop_native_client_resumes_once_from_its_cursor,
    "consumers/desktop-native-client.ts"
);
consumer!(
    tui_client_resumes_once_from_its_cursor,
    "consumers/tui-client.ts"
);
consumer!(
    tui_mini_transport_resumes_once_from_its_cursor,
    "consumers/tui-mini-transport.ts"
);
