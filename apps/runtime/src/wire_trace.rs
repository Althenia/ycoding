use crate::{convert, dispatch::Settled};
use prost::{Message, Name};
use std::{
    hash::{BuildHasher, RandomState},
    sync::LazyLock,
    time::Instant,
};
use ycoding_core::ycoding_store::analytics::operations::{self, Metric, Outcome};
use ycoding_protocol::{CONTRACT_DIGEST, v5};

pub(crate) const READ_TIMEOUT: &str = "The runtime could not complete the read in time";
pub(crate) const LOCAL_OVERLOAD: &str = "Request worker is overloaded";
pub(crate) const REMOTE_OVERLOAD: &str = "remote request capacity is full";

const TRACED: [&str; 5] = [
    "session.create",
    "session.get",
    "session.list",
    "session.snapshot",
    "workspace.list",
];

/// A request on one of the operations that decide Session availability, kept so its settlement can be logged
/// beside the connection epoch and request ID the peer and the relay also record. It holds no payload.
pub(crate) struct Trace {
    log: Option<(&'static str, Vec<String>)>,
    metric: Metric,
    operation_id: u32,
    started: Instant,
}

impl Trace {
    pub(crate) fn start(descriptor: &v5::OperationDescriptor) -> Option<Self> {
        if matches!(
            descriptor.diagnostic_name.as_str(),
            "health.get" | "monitoring.get"
        ) {
            return None;
        }
        let log = TRACED
            .into_iter()
            .find(|name| *name == descriptor.diagnostic_name)
            .map(|operation| (operation, descriptor.error_types.clone()));
        let metric = if descriptor.mutation == v5::MutationClass::Mutation as i32 {
            Metric::RpcWriteMicros
        } else {
            Metric::RpcReadMicros
        };
        Some(Self {
            log,
            metric,
            operation_id: descriptor.operation_id,
            started: Instant::now(),
        })
    }

    pub(crate) fn settled(
        self,
        route: &'static str,
        connection: &str,
        request: &str,
        settled: Option<&Settled>,
    ) {
        let elapsed = self.started.elapsed();
        let measured = match settled {
            Some(Settled::Result(result)) => rpc_outcome(result),
            Some(Settled::Bulk(_) | Settled::Asset { .. }) => Outcome::Ok,
            None => Outcome::Failed,
        };
        self.measure(route, connection, elapsed.as_micros() as u64, measured);
        let Some((operation, error_types)) = self.log else {
            return;
        };
        let (outcome, error_type) = match settled {
            Some(Settled::Result(result)) => match &result.outcome {
                Some(v5::result::Outcome::Error(error)) => (
                    "error",
                    Some(if error_types.contains(&error.type_name) {
                        error.type_name.as_str()
                    } else {
                        "other"
                    }),
                ),
                Some(_) => ("success", None),
                None => ("empty", None),
            },
            Some(Settled::Bulk(_) | Settled::Asset { .. }) => ("success", None),
            None => ("unsettled", None),
        };
        tracing::info!(
            route,
            %connection,
            %request,
            operation,
            outcome,
            error_type,
            elapsed_ms = elapsed.as_millis() as u64,
            "v5 request settled"
        );
    }

    /// Records a request that ends without a delivered result: `cancelled` by the peer, or `connection_closed`
    /// while the work may still finish, so a later read decides whether it took effect.
    pub(crate) fn abandoned(
        self,
        route: &'static str,
        connection: &str,
        request: &str,
        outcome: &'static str,
    ) {
        let elapsed = self.started.elapsed();
        self.measure(
            route,
            connection,
            elapsed.as_micros() as u64,
            if outcome == "cancelled" {
                Outcome::Cancelled
            } else {
                Outcome::Failed
            },
        );
        let Some((operation, _)) = self.log else {
            return;
        };
        tracing::info!(
            route,
            %connection,
            %request,
            operation,
            outcome,
            elapsed_ms = elapsed.as_millis() as u64,
            "v5 request settled"
        );
    }

    fn measure(&self, route: &str, connection: &str, micros: u64, outcome: Outcome) {
        let key = connection_key(connection);
        if let Some(workload) = (operations::Rpc {
            operation: self.operation_id,
            remote: route == "remote",
        })
        .encode()
        {
            operations::record_workload(self.metric, micros, outcome, workload, key);
        } else {
            operations::record_keyed(self.metric, micros, outcome, key);
        }
    }
}

pub(crate) fn connection_key(connection: &str) -> u64 {
    static KEYS: LazyLock<RandomState> = LazyLock::new(RandomState::new);
    KEYS.hash_one(connection)
}

fn rpc_outcome(result: &v5::Result) -> Outcome {
    match result.outcome.as_ref() {
        Some(v5::result::Outcome::Error(error)) => {
            if matches!(
                error.type_name.as_str(),
                "ycoding.v5.SessionBusyError" | "ycoding.v5.PtyResourceLimitError"
            ) {
                return Outcome::Busy;
            }
            let message = if error.type_name == v5::ServiceUnavailableError::full_name() {
                v5::ServiceUnavailableError::decode(error.payload.as_slice())
                    .ok()
                    .map(|wire| wire.message)
            } else if error.type_name == v5::ConnectorError::full_name() {
                v5::ConnectorError::decode(error.payload.as_slice())
                    .ok()
                    .map(|wire| wire.message)
            } else {
                None
            };
            match message
                .and_then(|wire| convert::domain(&wire).ok())
                .as_ref()
                .and_then(|message| message.as_str())
            {
                Some(READ_TIMEOUT) => Outcome::Timeout,
                Some(LOCAL_OVERLOAD | REMOTE_OVERLOAD) => Outcome::Busy,
                _ => Outcome::Failed,
            }
        }
        Some(_) => Outcome::Ok,
        None => Outcome::Failed,
    }
}

/// The first 12 hex digits of a contract digest: enough to tell two builds apart without logging a full hash.
pub(crate) fn contract(digest: &[u8]) -> String {
    digest
        .iter()
        .take(6)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(crate) fn local_contract() -> &'static str {
    &CONTRACT_DIGEST[..12]
}

/// A peer close reason reduced to a fixed label: a short lower- or upper-case token, otherwise `other`.
pub(crate) fn close_label(reason: &str) -> &str {
    let token = !reason.is_empty()
        && reason.len() <= 32
        && (reason
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
            || reason
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte == b'_'));
    if token { reason } else { "other" }
}

pub(crate) fn waiting_frames(carrier: &mut ycoding_moq::Carrier) -> usize {
    std::iter::from_fn(|| carrier.try_recv())
        .take_while(|incoming| !matches!(incoming, ycoding_moq::Incoming::Closed { .. }))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_reasons_reduce_to_fixed_labels() {
        assert_eq!(close_label("EPOCH"), "EPOCH");
        assert_eq!(close_label("client_closed"), "client_closed");
        assert_eq!(close_label(""), "other");
        assert_eq!(close_label("Session ses_secret deleted"), "other");
        assert_eq!(close_label(&"A".repeat(33)), "other");
    }

    #[test]
    fn contracts_log_a_twelve_digit_prefix() {
        assert_eq!(
            contract(&[0xab, 0x01, 0xff, 0x10, 0x00, 0x7f, 0x99]),
            "ab01ff10007f"
        );
        assert_eq!(local_contract().len(), 12);
        assert!(CONTRACT_DIGEST.starts_with(local_contract()));
    }

    #[test]
    fn rpc_failures_classify_fixed_worker_outcomes_without_storing_messages() {
        let local = |message| v5::Result {
            outcome: Some(v5::result::Outcome::Error(v5::TypedPayload {
                type_name: v5::ServiceUnavailableError::full_name(),
                payload: v5::ServiceUnavailableError {
                    tag: 1,
                    message: convert::text(message),
                    service: None,
                }
                .encode_to_vec(),
            })),
            ..Default::default()
        };
        assert_eq!(rpc_outcome(&local(READ_TIMEOUT)), Outcome::Timeout);
        assert_eq!(rpc_outcome(&local(LOCAL_OVERLOAD)), Outcome::Busy);
        assert_eq!(rpc_outcome(&local("other")), Outcome::Failed);
    }

    #[test]
    fn availability_operations_keep_detailed_tracing_without_observing_monitor_reads() {
        let descriptor = |name: &str| v5::OperationDescriptor {
            diagnostic_name: name.into(),
            ..Default::default()
        };
        assert!(
            Trace::start(&descriptor("session.create"))
                .unwrap()
                .log
                .is_some()
        );
        assert!(
            Trace::start(&descriptor("workspace.list"))
                .unwrap()
                .log
                .is_some()
        );
        assert!(
            Trace::start(&descriptor("session.prompt"))
                .unwrap()
                .log
                .is_none()
        );
        assert!(Trace::start(&descriptor("monitoring.get")).is_none());
        assert!(Trace::start(&descriptor("health.get")).is_none());
    }
}

#[cfg(test)]
pub(crate) mod departed_peer {
    use axum::{Router, routing::get};
    use compio::net::TcpListener;
    use cyper_axum::ws::WebSocketUpgrade;
    use std::{sync::mpsc, time::Duration};
    use ycoding_moq::{Carrier, SUBPROTOCOL, tungstenite::client::IntoClientRequest};
    use ycoding_protocol::limits;

    pub(crate) async fn carrier() -> Carrier {
        let (accepted, carriers) = async_channel::bounded(1);
        let router = Router::new().route(
            "/",
            get(move |upgrade: WebSocketUpgrade| {
                let accepted = accepted.clone();
                async move {
                    upgrade
                        .protocols([SUBPROTOCOL])
                        .on_upgrade(move |socket| async move {
                            let carrier = Box::pin(ycoding_moq::accept_websocket(
                                socket,
                                limits::CLIENT_FRAME_BYTES,
                            ))
                            .await
                            .unwrap();
                            accepted.send(carrier).await.unwrap();
                        })
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let _server = ycoding_core::exec::spawn_local(async move {
            cyper_axum::serve(listener, router).await.unwrap();
        });
        let request = format!("ws://{address}/").into_client_request().unwrap();
        let client = ycoding_moq::dial_websocket(request, limits::CLIENT_FRAME_BYTES)
            .await
            .unwrap();
        let carrier = carriers.recv().await.unwrap();
        client.close(1000, "done").await;
        ycoding_core::exec::timeout(Duration::from_secs(5), async {
            while carrier.send_capacity() != 0 {
                ycoding_core::exec::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        carrier
    }

    pub(crate) fn closes_within_five_seconds<F>(
        work: impl FnOnce(mpsc::Sender<()>) -> F + Send + 'static,
    ) where
        F: Future<Output = ()>,
    {
        let (progress, reached) = mpsc::channel();
        std::thread::spawn(move || {
            let done = progress.clone();
            compio::runtime::Runtime::new()
                .unwrap()
                .block_on(work(progress));
            let _ = done.send(());
        });
        reached
            .recv_timeout(Duration::from_secs(30))
            .expect("the departed peer was not arranged");
        reached
            .recv_timeout(Duration::from_secs(5))
            .expect("closing a connection whose peer is gone did not finish");
    }
}
