use super::{context_pressure, history, model_history, runner::messages, store::Service};
use crate::resources::attachment_store;
use std::ops::{Bound, ControlFlow};
use ycoding_ai::llm;
use ycoding_schema::{JsonValue, model, schema::NonNegativeInt, session, session_message};
use ycoding_store::{Error, IndexOrder, Snapshot};

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Switched,
    Blocked(Box<session::ModelSwitchBlocked>),
}

pub fn estimate(messages: &[llm::Message]) -> i64 {
    context_pressure::estimated_input_tokens(context_pressure::Usage {
        system: &[],
        tools: &[],
        messages,
    })
}

const RECENT_MESSAGES: usize = 128;

/// The tokens a change to `target` has to carry. Reading stops above `enough`, when there is one.
pub(crate) fn context_tokens(
    store: &Service,
    session: &session::Id,
    attachments: &attachment_store::Store,
    target: &model::Ref,
    downstream: bool,
    enough: Option<i64>,
) -> Result<i64, Error> {
    let snapshot = store.client.snapshot()?;
    let recorded = recorded_breakdown(&snapshot, session)?;
    let replay = messages::Replay {
        model: target.clone(),
        metadata_key: if downstream {
            "antigravity".into()
        } else {
            String::new()
        },
        accounts: Default::default(),
        states: Default::default(),
        cache_shared_context: false,
    };
    let mut tally = context_pressure::Tally::default();
    let mut updates = 0;
    model_history::each(&snapshot, session, Bound::Unbounded, |entry| {
        if let session_message::Info::System(system) = &entry.message
            && recorded.as_ref().is_some_and(|(seq, _)| entry.seq < *seq)
        {
            updates += context_pressure::estimate(&system.text.to_utf8().unwrap_or_default());
        }
        messages::convert(
            std::slice::from_ref(&entry.message),
            attachments,
            &replay,
            None,
        )
        .iter()
        .for_each(|message| tally.add(message));
        Ok(match enough {
            Some(enough) if tally.tokens() > enough => ControlFlow::Break(()),
            _ => ControlFlow::Continue(()),
        })
    })?;
    let overhead = recorded.map_or(0, |(_, breakdown)| {
        (breakdown.system.get() - updates).max(0) + breakdown.tools.get()
    });
    Ok(tally.tokens() + overhead)
}

fn recorded_breakdown(
    snapshot: &Snapshot,
    session: &session::Id,
) -> Result<
    Option<(
        i64,
        ycoding_schema::session_cache_diagnostics::ContextBreakdown,
    )>,
    Error,
> {
    let mut found = None;
    let mut seen = 0;
    history::visit(
        snapshot,
        session.as_lossless(),
        Bound::Unbounded,
        Bound::Unbounded,
        IndexOrder::Descending,
        |row, message| {
            seen += 1;
            found = match message {
                session_message::Info::Assistant(assistant) => assistant
                    .diagnostics
                    .and_then(|diagnostics| diagnostics.context_breakdown)
                    .map(|breakdown| (row.seq, breakdown)),
                _ => None,
            };
            Ok(match found.is_some() || seen == RECENT_MESSAGES {
                true => ControlFlow::Break(()),
                false => ControlFlow::Continue(()),
            })
        },
    )?;
    Ok(found)
}

pub fn decide_tokens(
    current: Option<&model::Ref>,
    target: &model::Ref,
    tokens: i64,
    budget: i64,
) -> Outcome {
    let Some(current) = current else {
        return Outcome::Switched;
    };
    if tokens < budget {
        return Outcome::Switched;
    }
    let nonnegative = |value| NonNegativeInt::new(value).expect("nonnegative context metric");
    Outcome::Blocked(Box::new(session::ModelSwitchBlocked {
        status: "blocked".into(),
        current_model: current.clone(),
        target_model: target.clone(),
        current_context_tokens: nonnegative(tokens),
        target_safe_input_tokens: nonnegative(budget.max(0)),
        required_reduction_tokens: nonnegative(tokens - budget.max(0) + 1),
        maximum_safe_summary_boundary: None::<session_message::Id>,
        reason: "context-window-exceeded".into(),
    }))
}

pub(super) fn intent_key(id: &session::Id) -> ycoding_schema::LosslessString {
    format!(
        "model-intent:{}",
        ycoding_schema::stringify_json(&JsonValue::String(id.as_lossless().clone()))
    )
    .into()
}
