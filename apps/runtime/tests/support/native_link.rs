use super::{Client, Endpoint, JsonValue, LocalAuth, parse_json, stringify_json};
use compio::net::{TcpListener, UdpSocket};
use futures_util::FutureExt;
use std::{
    cell::Cell,
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};

#[derive(Clone, Copy, Debug, Default)]
pub enum Condition {
    #[default]
    Clear,
    Delay,
    Jitter,
    Loss,
    Limited,
    Interrupted,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Traffic {
    pub downstream: usize,
    pub upstream: usize,
    pub dropped: usize,
    pub paced_bytes: usize,
    pub delays: [usize; 2],
}

#[derive(Default)]
pub struct Link {
    condition: Cell<Condition>,
    traffic: Cell<Traffic>,
}

impl Link {
    pub fn set(&self, condition: Condition) -> Traffic {
        self.condition.set(condition);
        self.traffic.take()
    }

    async fn forward(&self, socket: UdpSocket, server: SocketAddr) {
        let mut client = None;
        let mut buffer = Vec::with_capacity(65_536);
        loop {
            buffer.clear();
            let (result, packet) = socket.recv_from(buffer).await.into_parts();
            let (len, source) = result.unwrap();
            buffer = packet;
            let mut traffic = self.traffic.get();
            let destination = if source == server {
                traffic.downstream += 1;
                client.expect("unexpected server packet before client hello")
            } else {
                assert!(source.ip().is_loopback());
                assert_eq!(*client.get_or_insert(source), source);
                traffic.upstream += 1;
                server
            };
            let delay = match self.condition.get() {
                Condition::Interrupted => None,
                _ if source != server => Some(Duration::ZERO),
                Condition::Delay => Some(Duration::from_millis(10)),
                Condition::Jitter => {
                    let slot = traffic.downstream % 2;
                    traffic.delays[slot] += 1;
                    Some(Duration::from_millis([9, 1][slot]))
                }
                Condition::Loss if len >= 1_000 && traffic.dropped == 0 => None,
                Condition::Limited => {
                    traffic.paced_bytes += len;
                    Some(Duration::from_micros(len as u64 * 8))
                }
                Condition::Clear | Condition::Loss => Some(Duration::ZERO),
            };
            let Some(delay) = delay else {
                traffic.dropped += 1;
                self.traffic.set(traffic);
                continue;
            };
            self.traffic.set(traffic);
            if !delay.is_zero() {
                compio::time::sleep(delay).await;
            }
            let (sent, packet) = socket.send_to(buffer, destination).await.into_parts();
            assert_eq!(sent.unwrap(), len);
            buffer = packet;
        }
    }

    pub async fn run(direct: &Client, exercise: impl AsyncFnOnce(&Self, &Client)) {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let response = ycoding_core::exec::http_client_builder()
            .no_proxy()
            .redirect(cyper::redirect::Policy::none())
            .build()
            .unwrap()
            .get(direct.origin().join("/api/health").unwrap())
            .unwrap()
            .basic_auth("ycoding", direct.password())
            .unwrap()
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), http::StatusCode::OK);
        let JsonValue::Object(mut health) = parse_json(&response.text().await.unwrap()).unwrap()
        else {
            panic!("invalid runtime health")
        };
        let Some(JsonValue::Object(moq)) = health.get_mut(&"moq".into()) else {
            panic!("missing runtime MoQ endpoint")
        };
        let port = socket.local_addr().unwrap().port();
        let Some(JsonValue::Number(original)) =
            moq.insert("port".into(), JsonValue::Number(port.into()))
        else {
            panic!("missing runtime UDP port")
        };
        let server = SocketAddr::from((Ipv4Addr::LOCALHOST, original as u16));
        let body = stringify_json(&JsonValue::Object(health));
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let endpoint = Endpoint::explicit(&origin, direct.password().map(str::to_owned)).unwrap();
        let auth = LocalAuth::with_password(direct.password().unwrap());
        let router = axum::Router::new().route(
            "/api/health",
            axum::routing::get(move |headers: http::HeaderMap| async move {
                assert!(auth.authorized(&headers));
                ([("content-type", "application/json")], body)
            }),
        );
        let link = Self::default();
        let test = async {
            let (stop, stopped) = futures_channel::oneshot::channel();
            let (client, served) = futures_util::join!(
                async {
                    let client = Client::connect(endpoint).await.unwrap();
                    stop.send(()).unwrap();
                    client
                },
                async {
                    cyper_axum::serve(listener, router)
                        .with_graceful_shutdown(async { stopped.await.unwrap() })
                        .await
                }
            );
            served.unwrap();
            assert!(client.supports_tracks());
            assert_eq!(client.source_epoch(), direct.source_epoch());
            exercise(&link, &client).await;
            client.shutdown().await.unwrap();
        };
        futures_util::select_biased! {
            () = test.fuse() => (),
            () = link.forward(socket, server).fuse() => panic!("UDP link ended"),
        }
    }
}
