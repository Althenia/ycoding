use crate::{
    harness::{Engine, signal},
    resources::recall::event::Lessons,
};
use std::sync::Arc;
use ycoding_schema::{session, session_message};

#[derive(Clone)]
pub struct Hooks {
    pub engine: Arc<Engine>,
    pub lessons: Option<Arc<dyn Lessons>>,
}

impl Hooks {
    pub fn new(engine: Engine) -> Self {
        let engine = Arc::new(engine);
        Self {
            lessons: Some(engine.clone()),
            engine,
        }
    }
}

pub fn learn(
    hooks: &Hooks,
    session: session::Id,
    agent: String,
    messages: Vec<session_message::Info>,
) {
    let Some(trigger) = signal::detect(&session, &messages) else {
        return;
    };
    let engine = hooks.engine.clone();
    crate::exec::spawn(async move {
        if let Err(error) = engine.learn(&session, &agent, trigger).await {
            tracing::warn!(%error, "harness reflection failed");
        }
    })
    .detach();
}
