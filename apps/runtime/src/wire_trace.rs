use crate::dispatch::Settled;
use std::time::Instant;
use ycoding_protocol::{CONTRACT_DIGEST, v5};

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
    operation: &'static str,
    error_types: Vec<String>,
    started: Instant,
}

impl Trace {
    pub(crate) fn start(descriptor: &v5::OperationDescriptor) -> Option<Self> {
        TRACED
            .into_iter()
            .find(|name| *name == descriptor.diagnostic_name)
            .map(|operation| Self {
                operation,
                error_types: descriptor.error_types.clone(),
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
        let (outcome, error_type) = match settled {
            Some(Settled::Result(result)) => match &result.outcome {
                Some(v5::result::Outcome::Error(error)) => (
                    "error",
                    Some(if self.error_types.contains(&error.type_name) {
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
            operation = self.operation,
            outcome,
            error_type,
            elapsed_ms = self.started.elapsed().as_millis() as u64,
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
        tracing::info!(
            route,
            %connection,
            %request,
            operation = self.operation,
            outcome,
            elapsed_ms = self.started.elapsed().as_millis() as u64,
            "v5 request settled"
        );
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
    fn only_availability_operations_are_traced() {
        let descriptor = |name: &str| v5::OperationDescriptor {
            diagnostic_name: name.into(),
            ..Default::default()
        };
        assert!(Trace::start(&descriptor("session.create")).is_some());
        assert!(Trace::start(&descriptor("workspace.list")).is_some());
        assert!(Trace::start(&descriptor("session.prompt")).is_none());
    }
}
