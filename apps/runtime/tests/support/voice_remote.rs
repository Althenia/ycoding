use crate::support::{WAIT, insert_session, services, ts_worker::Worker, world};
use std::{sync::Arc, time::Duration};
use ycoding_core::{
    exec::timeout,
    ycoding_schema::{JsonValue, parse_json},
};
use ycoding_runtime::{
    Boxed, Environment, LocalAuth, Subscriptions,
    connector::{Connector, Control, Credential, Credentials, Enrolled, Error, Settings, State},
    standard,
};

struct Access(String);

impl Credentials for Access {
    fn enrolled(&self) -> Boxed<Result<Enrolled, Error>> {
        let enrolled = Enrolled::new(&self.0, "device".into());
        Box::pin(async move { enrolled })
    }

    fn access(&self) -> Boxed<Result<Credential, Error>> {
        let origin = self.0.clone();
        Box::pin(async move {
            Ok(Credential::new(
                "fixture".into(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as i64
                    + 600_000,
                origin,
                "device".into(),
            ))
        })
    }
}

pub async fn exercise(ended: &async_channel::Receiver<String>) {
    let mut worker = Worker::spawn("voice-relay.ts", &[]);
    let line = worker.phase("listening", WAIT).await;
    let JsonValue::Object(info) = parse_json(&line).unwrap() else {
        panic!("expected listening address")
    };
    let Some(JsonValue::String(port)) = info.get(&"port".into()) else {
        panic!("expected port")
    };
    let port = port.as_str().unwrap().parse::<u16>().unwrap();
    let root = world().core.state.join("voice-relay");
    std::fs::create_dir_all(&root).unwrap();
    insert_session("ses_voice_remote", root.to_str().unwrap(), None).await;
    insert_session(
        "ses_voice_unplaced",
        root.join("missing").to_str().unwrap(),
        None,
    )
    .await;
    let control = Control::open(&root).await.unwrap();
    let environment = Arc::new(Environment {
        services: services(LocalAuth::disabled(), true),
        urls: vec![],
        subscriptions: Subscriptions::default(),
        uploads: Default::default(),
    });
    let settings = Settings::new(Arc::new(Access(format!("http://127.0.0.1:{port}"))));
    let connector = Connector::start(
        control.clone(),
        settings,
        environment,
        Arc::new(standard().unwrap()),
    )
    .unwrap();
    control.set(true).await.unwrap();
    worker.phase("done", Duration::from_secs(20)).await;
    assert_eq!(control.status().state, State::On);
    connector.shutdown().await.unwrap();
    let mut epochs = Vec::new();
    for _ in 0..3 {
        epochs.push(timeout(WAIT, ended.recv()).await.unwrap().unwrap());
    }
    epochs.sort();
    assert_eq!(epochs, ["remote_0", "remote_1", "remote_2"]);
}
