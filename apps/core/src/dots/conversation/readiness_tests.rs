use super::*;
use tokio::sync::{mpsc, oneshot};
use ycoding_schema::parse_json;

#[tokio::test]
async fn reconnect_discards_an_outstanding_list_and_failed_reports_retry() {
    let configuration = Configuration::Enabled {
        access_revision: 1,
        profile: "fixture".into(),
        credential_id: "fixture".into(),
        account_id: "fixture".into(),
        account_generation: 1,
    };
    let placement = |id: &str| Placement {
        configuration: configuration.clone(),
        environment_id: id.into(),
        roots: Vec::new(),
    };
    let (placements, input) = watch::channel(Some(placement("first")));
    let (tx, mut requests) = mpsc::unbounded_channel();
    let config = configuration.clone();
    let task = tokio::spawn(async move {
        follow(input, &config, |method, params| {
            let (reply, answer) = oneshot::channel();
            tx.send((method, params, reply)).unwrap();
            async move { answer.await.unwrap() }
        })
        .await
    });
    let page = parse_json(r#"{"data":[{"id":"a","threadSource":"aeon","environments":[{"environmentId":"second"}]},{"id":"b","threadSource":"cloud_threads.create","environments":[{"environmentId":"second"}]}],"nextCursor":null}"#).unwrap();
    tokio::time::timeout(Duration::from_secs(12), async {
        let (method, _, mut first) = requests.recv().await.unwrap();
        assert_eq!(method, "thread/list");
        placements.send_replace(Some(placement("second")));
        first.closed().await;
        let (method, _, list) = requests.recv().await.unwrap();
        assert_eq!(method, "thread/list");
        list.send(Some(page.clone())).unwrap();
        for _ in 0..2 {
            let (method, params, reply) = requests.recv().await.unwrap();
            assert_eq!(method, "thread/environmentReady");
            assert_eq!(string(&params, "environmentId"), Some("second"));
            match string(&params, "threadId") {
                Some("a") => reply.send(Some(JsonValue::Null)).unwrap(),
                Some("b") => reply.send(None).unwrap(),
                _ => panic!("unexpected thread"),
            }
        }
        let (method, _, list) = requests.recv().await.unwrap();
        assert_eq!(method, "thread/list");
        list.send(Some(page)).unwrap();
        let (method, params, mut retry) = requests.recv().await.unwrap();
        assert_eq!(method, "thread/environmentReady");
        assert_eq!(string(&params, "threadId"), Some("b"));
        placements.send_replace(None);
        retry.closed().await;
        assert!(requests.try_recv().is_err());
    })
    .await
    .unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
}
