use std::{
    fmt,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use futures_util::StreamExt;
use url::Url;

pub const PATH: &str = "/remote/invite";
pub const DESTINATION: &str = "YCoding Remote";
pub const ACCOUNT: &str = "New remote account, one-time access key";
pub const EXPIRY: &str = "Checked when you accept";
pub const DECLINED: &str = "Invitation declined. No account or access key was created.";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const RESPONSE_BYTES: usize = 16 * 1024;
const KEY_CHARACTERS: usize = 32;
const KEY_ALPHABET: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

#[derive(Clone)]
pub struct Invitation {
    issuer: Url,
    token: String,
    unconfirmed: Arc<AtomicBool>,
}

impl fmt::Debug for Invitation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Invitation")
            .field("issuer", &self.issuer())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct AccessKey(String);

impl AccessKey {
    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for AccessKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("AccessKey")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Accepted(AccessKey),
    Expired,
    Invalid,
    TooMany,
    NotSent,
    Unconfirmed,
    PossiblyUsed,
}

#[derive(Clone, Debug)]
pub struct Answered {
    pub sign_in_address: String,
    pub retry: Option<Invitation>,
    pub outcome: Outcome,
}

impl Outcome {
    pub fn message(&self) -> &'static str {
        match self {
            Self::Accepted(_) => "Invitation accepted",
            Self::Expired => "This invite link has expired. Ask for a new invitation.",
            Self::Invalid => "This invite link was already used or is no longer valid.",
            Self::TooMany => "Too many attempts. Wait a moment, then try again.",
            Self::NotSent => "Nothing was sent. Try again.",
            Self::Unconfirmed => "Not confirmed. The link may be used up.",
            Self::PossiblyUsed => {
                "The first try may have used this link. If no account key was shown, ask for a new invitation."
            }
        }
    }

    pub fn retryable(&self) -> bool {
        matches!(
            self,
            Self::TooMany | Self::NotSent | Self::Unconfirmed | Self::PossiblyUsed
        )
    }
}

impl Invitation {
    pub fn parse(link: &str) -> Option<Self> {
        let url = Url::parse(link.trim()).ok()?;
        let secure = url.scheme() == "https"
            || url.scheme() == "http"
                && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        let token = url.fragment()?.to_owned();
        let valid = secure
            && url.path() == PATH
            && url.username().is_empty()
            && url.password().is_none()
            && token.len() == 43
            && token
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
        let issuer = Url::parse(&url.origin().ascii_serialization()).ok()?;
        valid.then_some(Self {
            issuer,
            token,
            unconfirmed: Arc::default(),
        })
    }

    pub fn issuer(&self) -> String {
        self.issuer.origin().ascii_serialization()
    }

    pub fn sign_in_address(&self) -> String {
        format!("{}/remote", self.issuer())
    }

    pub async fn accept(&self) -> Outcome {
        let outcome = compio::time::timeout(REQUEST_TIMEOUT, self.post())
            .await
            .unwrap_or(Outcome::Unconfirmed);
        match outcome {
            Outcome::Unconfirmed => {
                self.unconfirmed.store(true, Ordering::Release);
                outcome
            }
            Outcome::Expired | Outcome::Invalid if self.unconfirmed.load(Ordering::Acquire) => {
                Outcome::PossiblyUsed
            }
            outcome => outcome,
        }
    }

    pub fn answered(self, outcome: Outcome) -> Answered {
        Answered {
            sign_in_address: self.sign_in_address(),
            retry: outcome.retryable().then_some(self),
            outcome,
        }
    }

    async fn post(&self) -> Outcome {
        let _ = compio::rustls::crypto::ring::default_provider().install_default();
        let builder = cyper::Client::builder()
            .use_rustls_default()
            .redirect(cyper::redirect::Policy::none());
        let builder = if self.issuer.scheme() == "http" {
            builder.no_proxy()
        } else {
            builder
        };
        let Ok(client) = builder.build() else {
            return Outcome::NotSent;
        };
        let Ok(endpoint) = self.issuer.join("/api/auth/invite") else {
            return Outcome::NotSent;
        };
        let request = client
            .post(endpoint)
            .and_then(|request| request.header("origin", self.issuer()))
            .and_then(|request| request.json(&serde_json::json!({ "token": self.token })));
        let Ok(request) = request else {
            return Outcome::NotSent;
        };
        let response = match request.send().await {
            Ok(response) => response,
            Err(cyper::Error::HyperClient(error)) if error.is_connect() => return Outcome::NotSent,
            Err(_) => return Outcome::Unconfirmed,
        };
        match response.status().as_u16() {
            201 => {}
            410 => return Outcome::Expired,
            404 => return Outcome::Invalid,
            429 => return Outcome::TooMany,
            _ => return Outcome::Unconfirmed,
        }
        let mut stream = std::pin::pin!(response.bytes_stream());
        let mut body = Vec::new();
        while let Some(chunk) = stream.next().await {
            let Ok(chunk) = chunk else {
                return Outcome::Unconfirmed;
            };
            if body.len() + chunk.len() > RESPONSE_BYTES {
                return Outcome::Unconfirmed;
            }
            body.extend_from_slice(&chunk);
        }
        serde_json::from_slice::<serde_json::Value>(&body)
            .ok()
            .and_then(|body| access_key(body.get("accessKey")?.as_str()?))
            .map_or(Outcome::Unconfirmed, Outcome::Accepted)
    }
}

fn access_key(value: &str) -> Option<AccessKey> {
    let plain: String = value
        .chars()
        .filter(|character| !character.is_whitespace() && *character != '-')
        .map(|character| match character.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            character => character,
        })
        .collect();
    let valid = plain.len() == KEY_CHARACTERS
        && plain
            .chars()
            .all(|character| KEY_ALPHABET.contains(character));
    valid.then(|| {
        AccessKey(
            plain
                .as_bytes()
                .chunks(4)
                .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
                .collect::<Vec<_>>()
                .join("-"),
        )
    })
}

#[cfg(test)]
mod tests {
    use compio::{
        BufResult,
        io::{AsyncRead, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;

    const TOKEN: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNO_-";

    async fn issuer(
        status: &'static str,
        body: &'static str,
    ) -> (Invitation, compio::runtime::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let served = compio::runtime::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !String::from_utf8_lossy(&request).contains('}') {
                let BufResult(read, chunk) = stream.read(Vec::with_capacity(4096)).await;
                if read.unwrap() == 0 {
                    break;
                }
                request.extend_from_slice(&chunk);
            }
            let response = format!(
                "HTTP/1.1 {status}\r\nlocation: /elsewhere\r\nset-cookie: yc_session=made-up\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.into_bytes()).await;
            String::from_utf8(request).unwrap()
        });
        let link = format!("http://127.0.0.1:{port}{PATH}#{TOKEN}");
        (Invitation::parse(&link).unwrap(), served)
    }

    #[test]
    fn only_a_link_with_the_invite_path_and_token_is_accepted() {
        let good = format!("https://relay.invalid{PATH}#{TOKEN}");
        assert_eq!(
            Invitation::parse(&good).unwrap().issuer(),
            "https://relay.invalid"
        );
        for refused in [
            format!("http://relay.invalid{PATH}#{TOKEN}"),
            format!("https://relay.invalid/remote/other#{TOKEN}"),
            format!("https://user@relay.invalid{PATH}#{TOKEN}"),
            format!("https://relay.invalid{PATH}#short"),
            "https://relay.invalid/remote/invite".into(),
        ] {
            assert!(Invitation::parse(&refused).is_none(), "{refused}");
        }
    }

    #[compio::test]
    async fn one_post_carries_the_token_in_the_body_and_only_201_is_success() {
        let (invitation, served) = issuer(
            "201 Created",
            r#"{"accessKey":"ABCD1234ABCD1234ABCD1234ABCD1234"}"#,
        )
        .await;
        let outcome = invitation.accept().await;
        let Outcome::Accepted(key) = &outcome else {
            panic!("{outcome:?}");
        };
        assert_eq!(key.reveal(), "ABCD-1234-ABCD-1234-ABCD-1234-ABCD-1234");
        assert!(!format!("{outcome:?} {invitation:?}").contains("ABCD"));
        assert!(!format!("{invitation:?}").contains(TOKEN));
        let request = served.await.unwrap();
        assert!(request.starts_with("POST /api/auth/invite HTTP/1.1"));
        assert!(request.ends_with(&format!(r#"{{"token":"{TOKEN}"}}"#)));
        assert!(
            request
                .to_ascii_lowercase()
                .contains(&format!("origin: {}", invitation.issuer()))
        );
    }

    #[compio::test]
    async fn every_other_answer_is_named_and_a_redirect_is_not_followed() {
        for (status, outcome) in [
            ("410 Gone", Outcome::Expired),
            ("404 Not Found", Outcome::Invalid),
            ("429 Too Many Requests", Outcome::TooMany),
            ("302 Found", Outcome::Unconfirmed),
            ("500 Internal Server Error", Outcome::Unconfirmed),
            ("200 OK", Outcome::Unconfirmed),
        ] {
            let (invitation, served) = issuer(status, "{}").await;
            assert_eq!(invitation.accept().await, outcome, "{status}");
            served.await.unwrap();
        }
    }

    #[compio::test]
    async fn an_issuer_nobody_answers_on_means_nothing_was_sent() {
        let port = {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            listener.local_addr().unwrap().port()
        };
        let link = format!("http://127.0.0.1:{port}{PATH}#{TOKEN}");
        assert_eq!(
            Invitation::parse(&link).unwrap().accept().await,
            Outcome::NotSent
        );
    }

    #[test]
    fn only_a_key_of_exactly_32_issued_characters_is_a_key() {
        let shown = |value: &str| access_key(value).map(|key| key.reveal().to_owned());
        let full = "ABCD1234ABCD1234ABCD1234ABCD1234";
        let grouped = "ABCD-1234-ABCD-1234-ABCD-1234-ABCD-1234";
        assert_eq!(shown(full).as_deref(), Some(grouped));
        assert_eq!(
            shown("abcd i234 abcd-l234 ABCD1234ABCD1234").as_deref(),
            Some(grouped)
        );
        assert_eq!(
            shown(&"oO".repeat(16)).as_deref(),
            Some("0000-0000-0000-0000-0000-0000-0000-0000")
        );
        for refused in [
            full[..31].to_owned(),
            format!("{full}A"),
            format!("{}U", &full[..31]),
            format!("{}\u{e9}", &full[..31]),
            format!("{}_", &full[..31]),
        ] {
            assert_eq!(shown(&refused), None, "{refused}");
        }
    }

    #[compio::test]
    async fn a_201_without_a_whole_key_is_unconfirmed() {
        for body in [
            "{}",
            r#"{"accessKey":12345678901234567890123456789012}"#,
            r#"{"accessKey":"ABCD1234"}"#,
            r#"{"accessKey":"ABCD1234ABCD1234ABCD1234ABCD1234"#,
        ] {
            let (invitation, served) = issuer("201 Created", body).await;
            assert_eq!(invitation.accept().await, Outcome::Unconfirmed, "{body}");
            served.await.unwrap();
        }
    }

    #[compio::test]
    async fn a_lost_reply_is_sent_once_and_a_later_denial_proves_nothing() {
        for denial in ["404 Not Found", "410 Gone"] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let served = compio::runtime::spawn(async move {
                let mut requests = 0;
                for answer in [None, Some(denial)] {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let mut request = Vec::new();
                    while !request.contains(&b'}') {
                        let BufResult(read, chunk) = stream.read(Vec::with_capacity(4096)).await;
                        assert!(read.unwrap() > 0);
                        request.extend_from_slice(&chunk);
                    }
                    requests += 1;
                    if let Some(status) = answer {
                        let response = format!(
                            "HTTP/1.1 {status}\r\nconnection: close\r\ncontent-length: 0\r\n\r\n"
                        );
                        let _ = stream.write_all(response.into_bytes()).await;
                    }
                }
                requests
            });
            let link = format!("http://127.0.0.1:{port}{PATH}#{TOKEN}");
            let invitation = Invitation::parse(&link).unwrap();
            let first = invitation.accept().await;
            assert_eq!(first, Outcome::Unconfirmed);
            let retry = invitation.answered(first).retry.unwrap();
            let second = retry.accept().await;
            assert_eq!(second, Outcome::PossiblyUsed, "{denial}");
            assert!(second.retryable());
            assert_eq!(served.await.unwrap(), 2);
        }
    }

    #[test]
    fn a_final_answer_keeps_no_token() {
        let link = format!("https://relay.invalid{PATH}#{TOKEN}");
        for outcome in [
            Outcome::Accepted(access_key(&"A".repeat(32)).unwrap()),
            Outcome::Expired,
            Outcome::Invalid,
        ] {
            let answered = Invitation::parse(&link).unwrap().answered(outcome);
            assert!(answered.retry.is_none());
            assert_eq!(answered.sign_in_address, "https://relay.invalid/remote");
            assert!(!format!("{answered:?}").contains(TOKEN));
        }
    }
}
