mod support;

use std::time::{Duration, Instant};
use support::*;
use ycoding_client::{Client, Endpoint, recall};
use ycoding_core::exec::timeout;
use ycoding_core::ycoding_schema::parse_json;
use ycoding_core::ycoding_store::{
    KeyPart,
    session::{self as tables, NewEvent, SessionTable},
    tuple_key,
};
use ycoding_runtime::{LocalAuth, standard};

const LIMIT: usize = 20_000;

fn recorded(session: &str, index: usize, methods: &str) -> NewEvent {
    NewEvent {
        id: format!("evt_{session}_{index}").as_str().into(),
        aggregate_id: session.into(),
        created: 1_000 + index as i64,
        type_: "session.recall.recorded.1".into(),
        data: parse_json(&format!(r#"{{"sessionID":"{session}","key":"{session}_{index}","trigger":"prompt","methods":{methods},"outcome":"injected","items":[{{"kind":"memory","id":"facts/{index}","stage":"injected","method":"bm25","reason":"seeded","source":{{"id":"seed","revision":"1"}}}}],"elapsedMs":3,"injectedTokens":12}}"#)).unwrap(),
    }
}

fn step(session: &str, index: usize) -> NewEvent {
    NewEvent {
        id: format!("evt_{session}_step_{index}").as_str().into(),
        aggregate_id: session.into(),
        created: 500 + index as i64,
        type_: "session.lifecycle.recorded.1".into(),
        data: parse_json(&format!(r#"{{"sessionID":"{session}","step":{index},"decision":"recover","basis":"silent","recovery":false,"recalled":true}}"#)).unwrap(),
    }
}

async fn seed(id: &str, events: Vec<NewEvent>) {
    let store = &world().store;
    let mut row = store
        .snapshot()
        .unwrap()
        .get::<SessionTable>(&tuple_key(&[KeyPart::String(&"ses_rich".into())]))
        .unwrap()
        .unwrap();
    row.id = id.into();
    store
        .submit(move |tx| SessionTable::insert(tx, &row))
        .unwrap()
        .await
        .unwrap();
    let mut events = events.into_iter().peekable();
    while events.peek().is_some() {
        let batch = events.by_ref().take(500).collect::<Vec<_>>();
        store
            .submit(move |tx| {
                for event in &batch {
                    tables::append(tx, event, None)?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
    }
}

async fn connect() -> (ycoding_runtime::Server, Client) {
    let server = start(
        services(LocalAuth::with_password("synthetic"), true),
        standard().unwrap(),
    )
    .await;
    let origin = format!("http://{}", server.address());
    let client = Client::connect(Endpoint::explicit(&origin, Some("synthetic".into())).unwrap())
        .await
        .unwrap();
    (server, client)
}

macro_rules! count {
    ($rows:expr, $kind:literal) => {
        $rows.iter().filter(|row| row["type"] == $kind).count()
    };
}

macro_rules! fold {
    ($rows:expr) => {{
        let mut recall = recall::Recall::default();
        for row in $rows {
            recall.event(row);
        }
        recall
    }};
}

#[compio::test]
async fn a_session_above_the_limit_keeps_its_newest_recall_and_lifecycle_rows() {
    timeout(Duration::from_secs(240), async {
        const ID: &str = "ses_recall_large";
        let events = (0..5)
            .map(|index| step(ID, index))
            .chain((0..=LIMIT).map(|index| recorded(ID, index, r#"["bm25"]"#)))
            .collect();
        seed(ID, events).await;
        let (server, client) = connect().await;
        for attempt in ["first load", "reconnect"] {
            let history = recall::read_history(&client, ID, false)
                .await
                .unwrap_or_else(|error| panic!("{attempt}: {error}"));
            assert!(history.older_left_out && !history.incomplete, "{attempt}");
            let rows = history.rows;
            assert_eq!(rows.len(), LIMIT, "{attempt}");
            assert_eq!(rows[0]["data"]["key"], format!("{ID}_1"), "{attempt}");
            assert_eq!(rows[LIMIT - 1]["data"]["key"], format!("{ID}_{LIMIT}"));
        }
        let rows = recall::read_history(&client, ID, true).await.unwrap().rows;
        assert_eq!(count!(rows, "session.lifecycle.recorded"), 5);
        assert_eq!(count!(rows, "session.recall.recorded"), LIMIT);

        let started = Instant::now();
        let mut loaded = fold!(&rows);
        let first = started.elapsed();
        let previous = std::mem::take(&mut loaded.entries);
        let mut reloaded = fold!(&rows);
        let mut early = previous[previous.len() - 1].clone();
        early["id"] = "evt_during_load".into();
        early["created"] = 8_000_000_u64.into();
        early["data"]["key"] = "during_load".into();
        let mut previous = previous;
        previous.push(early);
        let started = Instant::now();
        reloaded.adopt(previous);
        let merged = started.elapsed();
        assert_eq!(reloaded.entries.len(), LIMIT);
        assert_eq!(reloaded.entries[LIMIT - 1]["id"], "evt_during_load");
        assert_eq!(
            reloaded
                .entries
                .iter()
                .filter(|entry| entry["data"]["key"] == format!("{ID}_{LIMIT}"))
                .count(),
            1,
            "a receipt held before and after a reload is not doubled"
        );
        eprintln!("fold of {} rows {first:?}, merge {merged:?}", rows.len());
        assert!(first < Duration::from_secs(2), "fold took {first:?}");
        assert!(merged < Duration::from_secs(2), "merge took {merged:?}");

        let mut live = reloaded;
        let mut row = rows[rows.len() - 1].clone();
        row["id"] = "evt_live".into();
        row["created"] = 9_000_000_u64.into();
        row["data"]["key"] = "live".into();
        live.event(&row);
        assert_eq!(live.entries.len(), LIMIT, "a live row keeps the bound");
        assert_eq!(live.entries[LIMIT - 1]["id"], "evt_live");
        client.shutdown().await.unwrap();
        server.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[compio::test]
async fn a_page_that_fails_after_the_first_keeps_the_rows_already_read() {
    timeout(Duration::from_secs(120), async {
        const ID: &str = "ses_recall_broken";
        let events = (0..600)
            .map(|index| {
                recorded(
                    ID,
                    index,
                    if index == 550 {
                        r#"["telepathy"]"#
                    } else {
                        r#"["bm25"]"#
                    },
                )
            })
            .collect();
        seed(ID, events).await;
        let (server, client) = connect().await;
        let history = recall::read_history(&client, ID, false)
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        assert!(history.incomplete && !history.older_left_out);
        let rows = history.rows;
        assert_eq!(rows.len(), 512);
        assert_eq!(rows[511]["data"]["key"], format!("{ID}_511"));
        client.shutdown().await.unwrap();
        server.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[compio::test]
async fn the_newest_rows_are_read_first_and_survive_a_failed_older_page() {
    timeout(Duration::from_secs(180), async {
        const ID: &str = "ses_recall_newest";
        const COUNT: usize = 12_000;
        let events = (0..COUNT)
            .map(|index| {
                recorded(
                    ID,
                    index,
                    if index == 3_000 {
                        r#"["telepathy"]"#
                    } else {
                        r#"["bm25"]"#
                    },
                )
            })
            .collect();
        seed(ID, events).await;
        let (server, client) = connect().await;
        let newest = recall::read_newest(&client, ID, false).await.unwrap();
        assert!(newest.len() <= 512);
        assert_eq!(newest.last().unwrap()["data"]["key"], format!("{ID}_{}", COUNT - 1));
        let history = recall::read_history(&client, ID, false).await.unwrap();
        assert!(history.incomplete);
        let keys = |index: usize| history.rows.iter().any(|row| row["data"]["key"] == format!("{ID}_{index}"));
        assert!(keys(COUNT - 1) && keys(5_000) && keys(0));
        assert!(!keys(3_000));
        assert!(history.rows.windows(2).all(|pair| pair[0]["durable"]["seq"].as_u64() < pair[1]["durable"]["seq"].as_u64()));
        client.shutdown().await.unwrap();
        server.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[compio::test]
async fn a_first_page_that_fails_is_reported() {
    timeout(Duration::from_secs(60), async {
        const ID: &str = "ses_recall_unreadable";
        seed(ID, vec![recorded(ID, 0, r#"["telepathy"]"#)]).await;
        let (server, client) = connect().await;
        assert!(recall::read_history(&client, ID, false).await.is_err());
        client.shutdown().await.unwrap();
        server.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}
