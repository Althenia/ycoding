use super::{native::Kind, text};
use crate::Fault;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const MAX_SETTLED: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Target<'a> {
    pub owner: &'a str,
    pub kind: Kind,
    pub id: &'a str,
}

#[derive(Default)]
pub(super) struct Settlements {
    by_owner: BTreeMap<String, BTreeMap<Kind, BTreeSet<String>>>,
    count: usize,
}

impl Settlements {
    pub fn contains(&self, target: Target<'_>) -> bool {
        self.by_owner
            .get(target.owner)
            .and_then(|kinds| kinds.get(&target.kind))
            .is_some_and(|ids| ids.contains(target.id))
    }

    pub fn record<'a>(&mut self, event: &'a Value) -> Result<Vec<Target<'a>>, Fault> {
        let targets = targets(event)
            .filter(|target| !self.contains(*target))
            .collect::<Vec<_>>();
        if self.count + targets.len() > MAX_SETTLED {
            return Err(Fault::internal(
                "Decision history limit reached; reconnect to resume",
            ));
        }
        for target in &targets {
            self.by_owner
                .entry(target.owner.into())
                .or_default()
                .entry(target.kind)
                .or_default()
                .insert(target.id.into());
        }
        self.count += targets.len();
        Ok(targets)
    }
}

fn targets(event: &Value) -> impl Iterator<Item = Target<'_>> {
    settlement(event)
        .into_iter()
        .flat_map(|(owner, id, kinds)| {
            kinds
                .iter()
                .copied()
                .map(move |kind| Target { owner, kind, id })
        })
}

fn settlement(event: &Value) -> Option<(&str, &str, &'static [Kind])> {
    use Kind::{Child, Form, Guardrail, Permission, Question, Review, StoppedRecovery};
    let data = &event["data"];
    let session = text(data, "sessionID")?;
    let durable = &event["durable"];
    if !durable.is_null() && text(durable, "aggregateID") != Some(session) {
        return None;
    }
    let (owner, id, kinds): (_, _, &[_]) = match text(event, "type")? {
        "permission.replied" | "permission.cancelled" | "permission.deferred" => {
            (session, text(data, "requestID")?, &[Permission])
        }
        "guardrail.replied" | "guardrail.cancelled" | "guardrail.deferred" => {
            (session, text(data, "requestID")?, &[Guardrail])
        }
        "question.replied" | "question.rejected" | "question.timed_out" | "question.deferred" => {
            (session, text(data, "requestID")?, &[Question])
        }
        "form.replied" | "form.cancelled" | "form.timed_out" | "form.deferred" => {
            (session, text(data, "id")?, &[Form])
        }
        "session.guardrail.decided" => (
            text(data, "reviewSessionID")?,
            text(data, "requestID")?,
            &[Guardrail],
        ),
        "session.task.updated" => {
            let change = &data["change"];
            let id = match text(change, "type")? {
                "question_answered" => text(&change["answer"], "questionID")?,
                "question_timed_out" => text(change, "questionID")?,
                _ => return None,
            };
            (session, id, &[Child])
        }
        "session.review.decided" => {
            let decision = &data["decision"];
            let kinds: &[_] = if decision["kind"] == "recovery" && decision["choice"] == "continue"
            {
                &[Review, StoppedRecovery]
            } else {
                &[Review]
            };
            (session, text(data, "itemID")?, kinds)
        }
        "session.review.withdrawn" => (session, text(data, "itemID")?, &[Review, StoppedRecovery]),
        "session.review.consumed" => (session, text(data, "itemID")?, &[Review]),
        "session.dots.decision.settled" => {
            let target = &data["target"];
            let (key, kinds): (_, &[_]) = match text(target, "kind")? {
                "permission" => ("requestID", &[Permission]),
                "guardrail" => ("requestID", &[Guardrail]),
                "question" => ("requestID", &[Question]),
                "form" => ("formID", &[Form]),
                "subagent_question" => ("questionID", &[Child]),
                "review" => ("itemID", &[Review]),
                _ => return None,
            };
            (session, text(target, key)?, kinds)
        }
        _ => return None,
    };
    Some((owner, id, kinds))
}
