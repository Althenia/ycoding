pub mod decisions;
mod feeds;
pub mod lifecycle;
pub mod native;
pub mod projection;
pub mod server;
pub mod wire;

use serde_json::Value;
use std::future::Future;
use ycoding_client::Scope;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fault {
    pub code: i32,
    pub message: String,
}

impl Fault {
    pub fn invalid(message: &str) -> Self {
        Self {
            code: -32602,
            message: message.into(),
        }
    }
    pub fn unsupported(message: &str) -> Self {
        Self {
            code: -32601,
            message: message.into(),
        }
    }
    pub fn internal(message: &str) -> Self {
        Self {
            code: -32603,
            message: message.into(),
        }
    }
}

pub trait Runtime: Send + Sync {
    fn call(
        &self,
        operation: &'static str,
        scope: Scope,
        body: Value,
    ) -> impl Future<Output = Result<Value, Fault>> + Send;
}
