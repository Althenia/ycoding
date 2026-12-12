use std::sync::Arc;
use ycoding_core::{
    process::guardrails::{Guardrails, Limits, Settings},
    tools::policy::{Authority, Publisher},
};

pub fn guardrails(store: &ycoding_store::Store) -> Guardrails {
    let authority = Authority {
        store: store.client(),
        agents: Arc::new(|agent| {
            Some((agent.cloned().unwrap_or_else(|| "build".into()), Vec::new()))
        }),
    };
    let publisher: Publisher = Arc::new(|_| Ok(()));
    Guardrails::new(
        authority,
        Settings {
            workdir: "/project".into(),
            custom: Arc::new(Vec::new),
            enabled: true,
            limits: Limits::default(),
        },
        publisher,
    )
}
