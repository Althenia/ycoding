use super::{
    native::{Inventory, Kind},
    text,
};
use crate::Fault;
use serde_json::Value;
use std::collections::BTreeMap;

const MAX_UNCONFIRMED: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Target<'a> {
    pub owner: &'a str,
    pub kind: Kind,
    pub id: &'a str,
}

#[derive(Default)]
pub(super) struct Settlements {
    by_owner: BTreeMap<String, BTreeMap<Kind, PendingScopes>>,
    count: usize,
}

type PendingScopes = BTreeMap<String, Option<String>>;

impl Settlements {
    pub fn contains(&self, target: Target<'_>) -> bool {
        self.by_owner
            .get(target.owner)
            .and_then(|kinds| kinds.get(&target.kind))
            .is_some_and(|ids| ids.contains_key(target.id))
    }

    pub fn record<'a, 'b>(
        &mut self,
        scopes: impl Iterator<Item = (Target<'a>, Option<&'b str>)>,
    ) -> Result<(), Fault> {
        let entries = scopes
            .filter(|(target, _)| !self.contains(*target))
            .collect::<Vec<_>>();
        if self.count + entries.len() > MAX_UNCONFIRMED {
            return Err(Fault::internal(
                "Unconfirmed decision limit reached; reconnect to resume",
            ));
        }
        self.count += entries.len();
        for (target, scope) in entries {
            self.by_owner
                .entry(target.owner.into())
                .or_default()
                .entry(target.kind)
                .or_default()
                .insert(target.id.into(), scope.map(str::to_owned));
        }
        Ok(())
    }

    pub fn confirm_absences(&mut self, session: &str, inventory: &Inventory) {
        if !inventory.complete() {
            return;
        }
        let mut remaining = 0;
        self.by_owner.retain(|owner, kinds| {
            kinds.retain(|kind, entries| {
                entries.retain(|id, scope| {
                    !inventory.confirms_absence(
                        session,
                        Target {
                            owner,
                            kind: *kind,
                            id,
                        },
                        scope.as_deref(),
                    )
                });
                remaining += entries.len();
                !entries.is_empty()
            });
            !kinds.is_empty()
        });
        self.count = remaining;
    }
}

pub(super) fn targets(event: &Value) -> impl Iterator<Item = Target<'_>> {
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
