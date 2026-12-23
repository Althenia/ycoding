use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::Duration,
};

use ycoding_client::account::{Account, DeviceState, Error, SignIn};

struct Relay {
    child: Child,
    origin: String,
    cookie: String,
    account: String,
}

impl Relay {
    fn start() -> Self {
        let harness = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../infra/cloudflare/test/integration/native-relay.ts");
        let mut child = Command::new("bun")
            .arg(harness)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let ready: serde_json::Value = serde_json::from_str(&line).unwrap();
        let field = |name: &str| ready[name].as_str().unwrap().to_owned();
        Self {
            origin: field("origin"),
            cookie: field("cookie"),
            account: field("account"),
            child,
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

async fn decide(relay: &Relay, sign_in: &SignIn, decision: &str) -> String {
    let client = cyper::Client::builder()
        .use_rustls_default()
        .redirect(cyper::redirect::Policy::none())
        .no_proxy()
        .build()
        .unwrap();
    let page = client
        .get(sign_in.url())
        .unwrap()
        .header("cookie", &relay.cookie)
        .unwrap()
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        page.contains("Test Host") && page.contains("Desktop") && page.contains(&relay.account)
    );
    let url = url::Url::parse(sign_in.url()).unwrap();
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(url.query_pairs())
        .append_pair("decision", decision)
        .finish();
    let response = client
        .post(format!("{}/api/auth/native/authorize", relay.origin))
        .unwrap()
        .header("cookie", &relay.cookie)
        .unwrap()
        .header("origin", &relay.origin)
        .unwrap()
        .header("content-type", "application/x-www-form-urlencoded")
        .unwrap()
        .body(body)
        .send()
        .await
        .unwrap();
    response.headers()["location"].to_str().unwrap().to_owned()
}

async fn sign_in(relay: &Relay, account: &Account, decision: &str) -> Result<(), Error> {
    let sign_in = account.begin_sign_in("Test Host").await.unwrap();
    let callback = decide(relay, &sign_in, decision).await;
    let finish = compio::runtime::spawn(sign_in.finish());
    let client = cyper::Client::builder()
        .use_rustls_default()
        .no_proxy()
        .build()
        .unwrap();
    client.get(callback).unwrap().send().await.unwrap();
    finish.await.unwrap()
}

fn stored(directory: &std::path::Path) -> (PathBuf, String) {
    let path = std::fs::read_dir(directory)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let token = std::fs::read_to_string(&path).unwrap();
    (path, token)
}

#[compio::test]
async fn a_native_app_signs_in_manages_devices_and_loses_access_when_its_session_ends() {
    let relay = Relay::start();
    let directory = tempfile::tempdir().unwrap();
    let account = Account::file_backed("Desktop", &relay.origin, directory.path()).unwrap();

    assert!(!account.signed_in().await.unwrap());
    assert_eq!(account.overview().await, Err(Error::SignedOut));
    assert_eq!(
        sign_in(&relay, &account, "cancel").await,
        Err(Error::Cancelled)
    );
    assert!(!account.signed_in().await.unwrap());

    sign_in(&relay, &account, "allow").await.unwrap();
    let overview = account.overview().await.unwrap();
    assert_eq!(overview.account, relay.account);
    let state = |id: &str| {
        overview
            .devices
            .iter()
            .find(|device| device.id == id)
            .map(|device| device.state)
    };
    assert_eq!(state("dev_online"), Some(DeviceState::Online));
    assert_eq!(state("dev_offline"), Some(DeviceState::Offline));
    assert_eq!(state("dev_revoked"), Some(DeviceState::Revoked));

    account.rename("dev_offline", Some("Travel")).await.unwrap();
    assert!(matches!(
        account.rename("dev_offline", Some(&"x".repeat(49))).await,
        Err(Error::Refused(_))
    ));
    account.revoke("dev_offline").await.unwrap();
    account.forget("dev_revoked").await.unwrap();
    let devices = account.overview().await.unwrap().devices;
    let travel = devices
        .iter()
        .find(|device| device.id == "dev_offline")
        .unwrap();
    assert_eq!(travel.display_name(), "Travel");
    assert_eq!(travel.state, DeviceState::Revoked);
    assert!(devices.iter().all(|device| device.id != "dev_revoked"));

    let (path, token) = stored(directory.path());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    account.sign_out().await.unwrap();
    assert!(!account.signed_in().await.unwrap());
    std::fs::write(&path, &token).unwrap();
    assert_eq!(account.overview().await, Err(Error::SignedOut));
    assert!(!path.exists());

    sign_in(&relay, &account, "allow").await.unwrap();
    drop(relay);
    assert_eq!(account.overview().await, Err(Error::Offline));
    assert!(account.signed_in().await.unwrap());
}

#[compio::test]
async fn a_silent_connection_does_not_hold_back_the_browser_reply() {
    let directory = tempfile::tempdir().unwrap();
    let account = Account::file_backed("Desktop", "https://relay.test", directory.path()).unwrap();
    let sign_in = account.begin_sign_in("Test Host").await.unwrap();
    let url = url::Url::parse(sign_in.url()).unwrap();
    let field = |name: &str| {
        url.query_pairs()
            .find(|(key, _)| key == name)
            .unwrap()
            .1
            .into_owned()
    };
    let redirect = url::Url::parse(&field("redirect_uri")).unwrap();
    let silent = compio::net::TcpStream::connect(("127.0.0.1", redirect.port().unwrap()))
        .await
        .unwrap();
    let finish = compio::runtime::spawn(sign_in.finish());
    let client = cyper::Client::builder()
        .use_rustls_default()
        .no_proxy()
        .build()
        .unwrap();
    let reply = format!("{redirect}?state={}&error=cancelled", field("state"));
    compio::time::timeout(Duration::from_secs(10), client.get(reply).unwrap().send())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finish.await.unwrap(), Err(Error::Cancelled));
    drop(silent);
}

#[compio::test]
async fn a_relay_without_app_sign_in_is_refused_before_the_browser_opens() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let relay = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
        let request = lines.next().unwrap().unwrap();
        while !lines.next().unwrap().unwrap().is_empty() {}
        stream
            .write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
            .unwrap();
        request
    });
    let directory = tempfile::tempdir().unwrap();
    let account = Account::file_backed("Desktop", &origin, directory.path()).unwrap();

    let refused = account.begin_sign_in("Test Host").await.map(|_| ());

    assert_eq!(
        refused,
        Err(Error::Refused(
            "This relay does not support signing in from the app yet. Update the relay, then sign in again."
                .into()
        ))
    );
    assert_eq!(
        relay.join().unwrap(),
        "GET /api/auth/native/authorize HTTP/1.1"
    );
}
