pub mod ask;
mod assets;
pub mod attendee;
pub mod audio;
pub mod bridge;
pub mod capture;
pub mod client;
pub mod config;
pub mod discovery;
pub mod history;
pub mod intelligence;
pub mod media;
pub mod owner;
pub mod participant;
pub mod pcm;
pub mod runtime;
pub mod service;
pub mod sources;
pub mod store;
pub mod tool;
pub mod transcription;
pub mod work;
pub mod yecho;

use std::future::Future;
use std::pin::Pin;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

fn prompt_evidence(value: &serde_json::Value) -> String {
    value.to_string().replace('$', "\\u0024")
}
