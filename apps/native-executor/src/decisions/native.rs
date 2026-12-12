use super::{settlement::Target, text};
use crate::{Fault, Runtime, projection::Projection};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use ycoding_client::Scope;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Owner {
    pub id: String,
    project: Value,
    location: Value,
    parent: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Kind {
    Permission,
    Guardrail,
    Question,
    Form,
    Child,
    Review,
    StoppedRecovery,
}

#[derive(PartialEq)]
pub(super) struct Candidate {
    pub kind: Kind,
    id: String,
    owner: Owner,
    pub row: Value,
    pub delivery: Option<Delivery>,
}

#[derive(Default)]
pub(super) struct Inventory {
    pub candidates: Vec<Candidate>,
    children: Option<BTreeSet<String>>,
    hidden: Vec<(String, Kind, String)>,
}

#[derive(PartialEq)]
pub(super) enum Delivery {
    Elicitation { turn: Option<String> },
    UserInput { turn: String, item: String },
}

pub(super) struct Call {
    pub operation: &'static str,
    pub scope: Scope,
    pub body: Value,
}

impl Candidate {
    pub fn owner_id(&self) -> &str {
        &self.owner.id
    }

    pub fn directory(&self) -> &str {
        self.owner.location["directory"]
            .as_str()
            .unwrap_or_default()
    }

    pub fn same_target(&self, other: &Self) -> bool {
        self.target() == other.target()
    }

    pub fn target(&self) -> Target<'_> {
        Target {
            owner: &self.owner.id,
            kind: self.kind,
            id: &self.id,
        }
    }

    pub fn inventory_scope(&self) -> Option<&str> {
        match self.kind {
            Kind::Child | Kind::StoppedRecovery => self.owner.parent.as_str(),
            Kind::Review => text(&self.row, "rootSessionID"),
            _ => None,
        }
    }

    fn delivery(&self, projection: &Projection, thread: &str) -> Option<Delivery> {
        let elicitation = |turn| Some(Delivery::Elicitation { turn });
        if self.kind == Kind::Child {
            let (turn, _) = projection.live_decision_turn(thread, None)?;
            return Some(Delivery::UserInput {
                turn: turn.into(),
                item: self.id.clone(),
            });
        }
        let questions = if self.kind == Kind::Question {
            &self.row["questions"]
        } else if self.kind == Kind::Review && self.row["payload"]["type"] == "question" {
            &self.row["payload"]["questions"]
        } else {
            return elicitation(None);
        };
        let questions = questions.as_array()?;
        if questions
            .iter()
            .any(|question| question["multiple"] == true && question["custom"] != false)
        {
            return None;
        }
        if self.kind == Kind::Review {
            return elicitation(None);
        }
        let tool = &self.row["tool"];
        let (turn, item) = projection.live_decision_turn(
            thread,
            Some((text(tool, "messageID")?, text(tool, "callID")?)),
        )?;
        if questions
            .iter()
            .any(|question| question["multiple"] == true)
        {
            return elicitation(Some(turn.into()));
        }
        if questions.iter().any(|question| {
            question["options"].as_array().is_some_and(|options| {
                options
                    .iter()
                    .any(|option| text(option, "label").is_some_and(|label| label.trim() != label))
            })
        }) {
            return None;
        }
        Some(Delivery::UserInput {
            turn: turn.into(),
            item: item?,
        })
    }

    pub fn call(&self, parent: &str, operation: &'static str, payload: Option<Value>) -> Call {
        let owner = &self.owner.id;
        let (scope, params) = match self.kind {
            Kind::Child => (
                Scope::Session(parent.into()),
                json!({"parentID":parent,"childID":owner,"questionID":self.id}),
            ),
            Kind::Review | Kind::StoppedRecovery => (
                Scope::Session(owner.clone()),
                json!({"sessionID":owner,"itemID":self.id}),
            ),
            Kind::Form => (
                Scope::Form(owner.clone()),
                json!({"sessionID":owner,"formID":self.id}),
            ),
            _ => (
                Scope::Session(owner.clone()),
                json!({"sessionID":owner,"requestID":self.id}),
            ),
        };
        let mut body = json!({"params":params});
        if let Some(payload) = payload {
            body["payload"] = payload;
        }
        Call {
            operation,
            scope,
            body,
        }
    }
}

impl Inventory {
    pub fn complete(&self) -> bool {
        self.children.is_some()
    }

    pub fn confirms_absence(&self, session: &str, target: Target<'_>, scope: Option<&str>) -> bool {
        let Some(children) = &self.children else {
            return false;
        };
        let covered = match target.kind {
            Kind::Child | Kind::StoppedRecovery => {
                scope == Some(session) || children.contains(target.owner)
            }
            Kind::Review => target.owner == session || scope == Some(session),
            _ => target.owner == session,
        };
        covered && !self.contains(target)
    }

    fn contains(&self, target: Target<'_>) -> bool {
        self.candidates
            .iter()
            .any(|candidate| candidate.target() == target)
            || self.hidden.iter().any(|(owner, kind, id)| {
                owner == target.owner && *kind == target.kind && id == target.id
            })
    }
}

pub(super) async fn pending(
    runtime: &impl Runtime,
    projection: &Projection,
    thread: &str,
    session: &str,
    previous: Option<&Owner>,
) -> Result<(Owner, Inventory), Fault> {
    let (owner, active) = match session_owner(runtime, session).await {
        Ok(found) => found,
        Err(error) if error.code == -32602 => match previous {
            Some(owner) => return Ok((owner.clone(), Inventory::default())),
            None => return Err(error),
        },
        Err(error) => return Err(error),
    };
    if !active || previous.is_some_and(|previous| previous != &owner) {
        return Ok((owner, Inventory::default()));
    }
    let params = || json!({"params":{"sessionID":session}});
    let scope = || Scope::Session(session.into());
    let (permission, guardrail, question, form, review, children) = futures_util::try_join!(
        runtime.call("session.permission.list", scope(), params()),
        runtime.call("session.guardrail.request.list", scope(), params()),
        runtime.call("session.question.list", scope(), params()),
        runtime.call("session.form.list", Scope::Form(session.into()), params()),
        runtime.call("session.review.list", scope(), params()),
        children(runtime, session),
    )?;
    let invalid = || Fault::internal("Native decisions are not representable");
    let mut candidates = Vec::new();
    let mut hidden = Vec::new();
    let mut other_owners = BTreeMap::new();
    let child_owners = children
        .iter()
        .filter(|row| text(row, "parentID") == Some(session))
        .filter_map(|row| text(row, "sessionID"))
        .map(str::to_owned)
        .collect();
    for (kind, rows) in [
        (Kind::Permission, permission),
        (Kind::Guardrail, guardrail),
        (Kind::Question, question),
        (Kind::Form, form),
        (Kind::Review, review),
        (Kind::Child, Value::Array(children)),
    ] {
        for mut row in rows.as_array().ok_or_else(invalid)?.iter().cloned() {
            let target = text(&row, "sessionID").ok_or_else(invalid)?;
            let kind = if kind == Kind::Child {
                if text(&row, "parentID") != Some(session) || target == session {
                    continue;
                }
                if row["state"] == "waiting"
                    && row["question"].is_object()
                    && row["question"]["deferred"] != true
                {
                    Kind::Child
                } else if row["stoppedRecovery"].is_object() {
                    Kind::StoppedRecovery
                } else {
                    continue;
                }
            } else if target != session
                && (kind != Kind::Review || text(&row, "rootSessionID") != Some(session))
            {
                continue;
            } else {
                kind
            };
            let decision = match kind {
                Kind::Child => &row["question"],
                Kind::StoppedRecovery => &row["stoppedRecovery"],
                _ => &row,
            };
            let id = text(
                decision,
                if matches!(kind, Kind::Review | Kind::StoppedRecovery) {
                    "itemID"
                } else {
                    "id"
                },
            )
            .ok_or_else(invalid)?
            .to_owned();
            let target_owner = if target == session {
                owner.clone()
            } else {
                if !other_owners.contains_key(target) {
                    let resolved = match session_owner(runtime, target).await {
                        Ok(found) => Some(found),
                        Err(error) if error.code == -32602 => None,
                        Err(error) => return Err(error),
                    };
                    other_owners.insert(target.to_owned(), resolved);
                }
                let Some(Some((other, active))) = other_owners.get(target) else {
                    hidden.push((target.to_owned(), kind, id));
                    continue;
                };
                if !active
                    || owner.project != other.project
                    || owner.location != other.location
                    || (matches!(kind, Kind::Child | Kind::StoppedRecovery)
                        && other.parent != session)
                {
                    hidden.push((target.to_owned(), kind, id));
                    continue;
                }
                other.clone()
            };
            if kind == Kind::Child {
                row = row["question"].take();
            } else if kind == Kind::StoppedRecovery {
                row = row["stoppedRecovery"].take();
            }
            let mut candidate = Candidate {
                kind,
                id,
                owner: target_owner,
                row,
                delivery: None,
            };
            candidate.check()?;
            candidate.delivery = candidate.delivery(projection, thread);
            if candidates
                .iter()
                .any(|existing| candidate.same_target(existing))
            {
                return Err(invalid());
            }
            candidates.push(candidate);
        }
    }
    Ok((
        owner,
        Inventory {
            candidates,
            children: Some(child_owners),
            hidden,
        },
    ))
}

async fn session_owner(runtime: &impl Runtime, session: &str) -> Result<(Owner, bool), Fault> {
    let mut row = runtime
        .call(
            "session.get",
            Scope::Session(session.into()),
            json!({"params":{"sessionID":session}}),
        )
        .await?;
    if text(&row, "id") != Some(session)
        || text(&row, "projectID").is_none()
        || text(&row["location"], "directory").is_none()
        || !row["time"].is_object()
    {
        return Err(Fault::internal(
            "Native Session ownership is not representable",
        ));
    }
    let active = row["time"]["archived"].is_null();
    Ok((
        Owner {
            id: session.into(),
            project: row["projectID"].take(),
            location: row["location"].take(),
            parent: row["parentID"].take(),
        },
        active,
    ))
}

async fn children(runtime: &impl Runtime, parent: &str) -> Result<Vec<Value>, Fault> {
    let invalid = || Fault::internal("Native child page is not representable");
    let mut cursor = None;
    let mut visited = BTreeSet::new();
    let mut rows = Vec::new();
    loop {
        let mut query = json!({"limit":10});
        if let Some(cursor) = cursor {
            query["cursor"] = Value::String(cursor);
        }
        let mut page = runtime
            .call(
                "session.subagent.list",
                Scope::Session(parent.into()),
                json!({"params":{"parentID":parent},"query":query}),
            )
            .await?;
        rows.append(page["data"].as_array_mut().ok_or_else(invalid)?);
        match &page["cursor"]["next"] {
            Value::Null => return Ok(rows),
            Value::String(next) if !next.is_empty() && visited.insert(next.clone()) => {
                cursor = Some(next.clone())
            }
            _ => return Err(invalid()),
        }
    }
}
