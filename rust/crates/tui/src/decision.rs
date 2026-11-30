use crate::wire::{self, field};
use serde_json::{Value, json};
use std::{collections::BTreeSet, io};
use ycoding_client::{Client, Location, Scope};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Kind {
    Guardrail,
    Permission,
    Form,
    Question,
    Review,
    ChildQuestion,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) struct Identity {
    kind: Kind,
    owner: String,
    id: String,
    child: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct Pending {
    pub identity: Identity,
    pub title: String,
    pub detail: Vec<String>,
    pub actions: Vec<&'static str>,
    pub input_hint: Option<&'static str>,
    pub location: Option<Location>,
    source: Value,
}

pub(crate) struct Call {
    pub operation: &'static str,
    pub scope: Scope,
    pub request: Value,
}

impl Pending {
    pub(crate) fn is_review(&self) -> bool {
        self.identity.kind == Kind::Review
    }

    pub(crate) fn blocks_prompt(&self) -> bool {
        self.location.is_none()
            && matches!(
                self.identity.kind,
                Kind::Guardrail | Kind::Permission | Kind::Form
            )
    }

    pub fn control(&self, selected: usize, draft: &str) -> io::Result<Call> {
        let invalid = || io::Error::other("that action is not available for this request");
        let action = *self.actions.get(selected).ok_or_else(invalid)?;
        let Identity {
            kind,
            owner,
            id,
            child,
        } = &self.identity;
        let session = || Scope::Session(owner.clone());
        let request_id = || json!({"sessionID":owner,"requestID":id});
        let reply = || match action {
            "Allow once" => Ok("once"),
            "Allow for this Session" => Ok("always"),
            "Deny" => Ok("reject"),
            _ => Err(invalid()),
        };
        let mut params = request_id();
        let mut payload = None;
        let (operation, scope) = match kind {
            Kind::Guardrail => {
                let operation = match action {
                    "Cancel request" => "session.guardrail.request.cancel",
                    "Show again" => "session.guardrail.request.retry",
                    _ => {
                        payload = Some(json!({"reply":reply()?}));
                        "session.guardrail.request.reply"
                    }
                };
                (operation, session())
            }
            Kind::Permission => {
                let operation = if action == "Deny" {
                    payload = Some(json!({}));
                    "session.permission.reject"
                } else {
                    payload = Some(json!({"reply":reply()?}));
                    "session.permission.reply"
                };
                (operation, session())
            }
            Kind::Form => {
                params = json!({"sessionID":owner,"formID":id});
                let operation = if action == "Cancel request" {
                    "session.form.cancel"
                } else {
                    payload = Some(json!({"answer": form_answer(&self.source, draft)?}));
                    "session.form.reply"
                };
                let scope = self
                    .location
                    .clone()
                    .map_or_else(|| Scope::Form(owner.clone()), Scope::GlobalForm);
                (operation, scope)
            }
            Kind::Question => {
                let operation = if action == "Reject question" {
                    "session.question.reject"
                } else {
                    payload = Some(json!({"answers": question_answer(&self.source, draft)?}));
                    "session.question.reply"
                };
                (operation, session())
            }
            Kind::ChildQuestion => {
                params = json!({"parentID":owner,"childID":child.as_deref().ok_or_else(invalid)?,"questionID":id});
                if draft.trim().is_empty() {
                    return Err(io::Error::other("type an answer before sending"));
                }
                payload = Some(json!({"text":draft}));
                ("session.subagent.answer", session())
            }
            Kind::Review => {
                params = json!({"sessionID":owner,"itemID":id});
                let kind = field(&self.source, "kind").ok_or_else(invalid)?;
                let source = &self.source["payload"];
                let decision = match (kind, action) {
                    ("question" | "subagent_question", "Dismiss") => {
                        json!({"kind":kind,"dismissed":true})
                    }
                    ("question", "Reply") if source["type"] == "form" => {
                        json!({"kind":kind,"answers":form_answer(source,draft)?})
                    }
                    ("question", "Reply") => {
                        json!({"kind":kind,"answers":question_answer(source,draft)?})
                    }
                    ("subagent_question", "Reply") if !draft.trim().is_empty() => {
                        json!({"kind":kind,"text":draft})
                    }
                    ("guardrail" | "permission", _) => json!({"kind":kind,"reply":reply()?}),
                    ("recovery", "Continue") => json!({"kind":kind,"choice":"continue"}),
                    ("recovery", "Stop") => json!({"kind":kind,"choice":"stop"}),
                    _ => return Err(invalid()),
                };
                payload = Some(json!({"decision":decision}));
                ("session.review.decide", session())
            }
        };
        let mut request = json!({"params":params});
        if let Some(payload) = payload {
            request["payload"] = payload;
        }
        Ok(Call {
            operation,
            scope,
            request,
        })
    }

    fn parse(kind: Kind, owner: &str, item: &Value) -> Option<Self> {
        let session = field(item, "sessionID")?;
        let owner = match kind {
            Kind::ChildQuestion if field(item, "parentID") == Some(owner) => owner,
            Kind::Guardrail | Kind::Review if field(item, "rootSessionID") == Some(owner) => {
                session
            }
            _ if kind != Kind::ChildQuestion && session == owner => session,
            _ => return None,
        };
        let id = match kind {
            Kind::Review => field(item, "itemID")?,
            Kind::ChildQuestion if item["question"]["deferred"].as_bool() != Some(true) => {
                field(&item["question"], "id")?
            }
            Kind::ChildQuestion => return None,
            _ => field(item, "id")?,
        };
        let identity = Identity {
            kind,
            owner: owner.into(),
            id: id.into(),
            child: (kind == Kind::ChildQuestion).then(|| session.to_owned()),
        };
        let content = if kind == Kind::Review {
            &item["payload"]
        } else {
            item
        };
        let category = if kind == Kind::Review {
            field(content, "type")?
        } else {
            ""
        };
        let mut detail = Vec::new();
        if let Some(reason) = field(item, "reason") {
            detail.push(reason.into());
        }
        let (title, actions, input_hint) = match (kind, category) {
            (Kind::Guardrail, _) | (Kind::Review, "guardrail") => {
                describe_operation(content, &mut detail);
                let mut actions = vec!["Deny", "Allow once"];
                if content["hardReview"].as_bool() == Some(false)
                    || (kind == Kind::Guardrail && content.get("hardReview").is_none())
                {
                    actions.push("Allow for this Session");
                }
                if kind == Kind::Guardrail {
                    actions.extend(["Show again", "Cancel request"]);
                }
                ("Guardrail review".into(), actions, None)
            }
            (Kind::Permission, _) | (Kind::Review, "permission") => {
                describe_operation(content, &mut detail);
                let mut actions = vec!["Deny", "Allow once"];
                if content["save"]
                    .as_array()
                    .is_some_and(|values| !values.is_empty())
                {
                    actions.push("Allow for this Session");
                }
                ("Permission request".into(), actions, None)
            }
            (Kind::Form, _) | (Kind::Review, "form") => {
                describe_form(content, &mut detail);
                (
                    field(content, "title").unwrap_or("Form").into(),
                    vec![
                        "Reply",
                        if kind == Kind::Form {
                            "Cancel request"
                        } else {
                            "Dismiss"
                        },
                    ],
                    Some("JSON object: field keys and typed values"),
                )
            }
            (Kind::Question, _) | (Kind::Review, "question") => {
                describe_question(content, &mut detail);
                (
                    "Question".into(),
                    vec![
                        "Reply",
                        if kind == Kind::Question {
                            "Reject question"
                        } else {
                            "Dismiss"
                        },
                    ],
                    Some("JSON array of answers, e.g. [[\"option\"]]"),
                )
            }
            (Kind::ChildQuestion, _) | (Kind::Review, "subagent_question") => {
                let question = if kind == Kind::ChildQuestion {
                    &item["question"]
                } else {
                    content
                };
                detail.push(field(question, "text")?.into());
                (
                    "Subagent question".into(),
                    if kind == Kind::ChildQuestion {
                        vec!["Reply"]
                    } else {
                        vec!["Reply", "Dismiss"]
                    },
                    Some("Type the answer as plain text"),
                )
            }
            (Kind::Review, "recovery") => {
                detail.push(
                    "The backend could not confirm whether interrupted work completed.".into(),
                );
                for tool in list(&content["tools"]) {
                    if let Some(name) = field(tool, "name") {
                        detail.push(name.into());
                    }
                }
                ("Restart recovery".into(), vec!["Continue", "Stop"], None)
            }
            _ => return None,
        };
        detail.push(format!(
            "Session {} · request {}",
            identity.owner, identity.id
        ));
        if let Some(child) = &identity.child {
            detail.push(format!("Child Session {child}"));
        }
        if let Some(assessment) = content.get("assessment")
            && let (Some(mode), Some(source)) = (
                field(assessment, "mode"),
                field(assessment, "sourceSessionID"),
            )
        {
            detail.push(format!("Answers {mode} · source {source}"));
        }
        Some(Self {
            identity,
            title,
            detail,
            actions,
            input_hint,
            location: None,
            source: item.clone(),
        })
    }
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn describe_operation(content: &Value, detail: &mut Vec<String>) {
    if let Some(action) = field(content, "action") {
        detail.push(action.into());
    }
    if let Some(reason) =
        field(content, "reason").filter(|value| !detail.iter().any(|item| item == value))
    {
        detail.push(reason.into());
    }
    detail.extend(
        list(&content["resources"])
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned),
    );
    if let Some(source) = content.get("source") {
        for key in ["messageID", "callID"] {
            if let Some(value) = field(source, key) {
                detail.push(format!("{key}: {value}"));
            }
        }
    }
    if content["hardReview"].as_bool() == Some(true) {
        detail.push("Hard guardrail · one-time decisions only".into());
    }
    if let Some(values) = content["save"]
        .as_array()
        .filter(|values| !values.is_empty())
    {
        detail.push("Allow for this Session covers this operation and these patterns:".into());
        detail.extend(values.iter().filter_map(Value::as_str).map(str::to_owned));
    }
}

fn describe_form(content: &Value, detail: &mut Vec<String>) {
    for field_value in list(&content["fields"]) {
        let key = field(field_value, "key").unwrap_or_default();
        let kind = field(field_value, "type").unwrap_or_default();
        let required = if field_value["required"].as_bool() == Some(true) {
            " · required"
        } else {
            ""
        };
        let title = field(field_value, "title").unwrap_or(key);
        detail.push(format!("{title} · {key} ({kind}{required})"));
        if let Some(description) = field(field_value, "description") {
            detail.push(description.into());
        }
        for option in list(&field_value["options"]) {
            let value = field(option, "value").unwrap_or_default();
            let label = field(option, "label").unwrap_or(value);
            detail.push(format!("  {label} · {value}"));
        }
        if kind == "external" {
            detail.push("External interaction is not submitted by the terminal.".into());
        }
    }
}

fn describe_question(content: &Value, detail: &mut Vec<String>) {
    for (index, question) in list(&content["questions"]).iter().enumerate() {
        if let Some(text) = field(question, "question") {
            detail.push(format!("{}. {text}", index + 1));
        }
        for option in list(&question["options"]) {
            if let Some(label) = field(option, "label") {
                detail.push(format!(
                    "  {label} · {}",
                    field(option, "description").unwrap_or_default()
                ));
            }
        }
    }
}

fn form_answer(form: &Value, draft: &str) -> io::Result<Value> {
    let invalid =
        || io::Error::other("enter a JSON object with the Form's field keys and typed values");
    let answer: Value = serde_json::from_str(draft).map_err(|_| invalid())?;
    let fields = list(&form["fields"]);
    for (key, value) in answer.as_object().ok_or_else(invalid)? {
        let field_value = fields
            .iter()
            .find(|value| field(value, "key") == Some(key))
            .ok_or_else(invalid)?;
        let valid = match field(field_value, "type") {
            Some("string") => value.is_string(),
            Some("boolean") => value.is_boolean(),
            Some("integer") => value.as_f64().is_some_and(|number| {
                number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0
            }),
            Some("number") => value.is_number(),
            Some("multiselect") => value
                .as_array()
                .is_some_and(|items| items.iter().all(Value::is_string)),
            _ => false,
        };
        if !valid {
            return Err(invalid());
        }
    }
    Ok(answer)
}

fn question_answer(request: &Value, draft: &str) -> io::Result<Value> {
    let invalid =
        || io::Error::other("enter one JSON string array per question, using its offered labels");
    let answers: Value = serde_json::from_str(draft).map_err(|_| invalid())?;
    let answers_array = answers.as_array().ok_or_else(invalid)?;
    let questions = request["questions"].as_array().ok_or_else(invalid)?;
    if answers_array.len() != questions.len() {
        return Err(invalid());
    }
    for (answer, question) in answers_array.iter().zip(questions) {
        let selections = answer.as_array().ok_or_else(invalid)?;
        if selections.is_empty()
            || (question["multiple"].as_bool() != Some(true) && selections.len() != 1)
        {
            return Err(invalid());
        }
        let mut seen = BTreeSet::new();
        for selection in selections {
            let entry = selection
                .as_str()
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(invalid)?;
            if !seen.insert(entry)
                || (question["custom"].as_bool() == Some(false)
                    && !list(&question["options"])
                        .iter()
                        .any(|option| field(option, "label") == Some(entry)))
            {
                return Err(invalid());
            }
        }
    }
    Ok(answers)
}

pub(crate) async fn read_location(
    client: &Client,
    location: &Location,
) -> io::Result<Vec<Pending>> {
    let mut query = json!({"directory":location.directory});
    if let Some(workspace) = &location.workspace_id {
        query["workspace"] = json!(workspace);
    }
    let result = wire::read(
        client,
        "form.request.list",
        Scope::Location(location.clone()),
        json!({"query":{"location":query}}),
    )
    .await?;
    location_forms(location, &result)
}

fn location_forms(location: &Location, result: &Value) -> io::Result<Vec<Pending>> {
    let resolved = &result["location"];
    if field(resolved, "directory") != Some(location.directory.as_str())
        || field(resolved, "workspaceID") != location.workspace_id.as_deref()
    {
        return Err(io::Error::other(
            "the backend returned Forms for a different Location",
        ));
    }
    let items = result["data"]
        .as_array()
        .ok_or_else(|| io::Error::other("invalid Location Form list"))?;
    let mut seen = BTreeSet::new();
    Ok(items
        .iter()
        .filter_map(|item| {
            let mut form = Pending::parse(Kind::Form, "global", item)?;
            if !seen.insert(form.identity.clone()) {
                return None;
            }
            form.location = Some(location.clone());
            Some(form)
        })
        .collect())
}

pub(crate) async fn read(client: &Client, id: &str) -> io::Result<Vec<Pending>> {
    let session = || Scope::Session(id.to_owned());
    let params = || json!({"params":{"sessionID":id}});
    let (guardrail, permission, form, question, review, child) = tokio::try_join!(
        wire::read(
            client,
            "session.guardrail.request.list",
            session(),
            params()
        ),
        wire::read(client, "session.permission.list", session(), params()),
        wire::read(
            client,
            "session.form.list",
            Scope::Form(id.to_owned()),
            params()
        ),
        wire::read(client, "session.question.list", session(), params()),
        wire::read(client, "session.review.list", session(), params()),
        children(client, id),
    )?;
    let mut pending = Vec::new();
    for (kind, items) in [
        (Kind::Guardrail, &guardrail["data"]),
        (Kind::Permission, &permission["data"]),
        (Kind::Form, &form["data"]),
        (Kind::Question, &question["data"]),
        (Kind::Review, &review["data"]),
        (Kind::ChildQuestion, &child),
    ] {
        let items = items
            .as_array()
            .ok_or_else(|| io::Error::other("pending decisions are not representable"))?;
        pending.extend(
            items
                .iter()
                .filter_map(|item| Pending::parse(kind, id, item)),
        );
    }
    let mut seen = BTreeSet::new();
    pending.retain(|item| seen.insert(item.identity.clone()));
    Ok(pending)
}

async fn children(client: &Client, id: &str) -> io::Result<Value> {
    let mut tasks = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..50 {
        let mut page = wire::read(
            client,
            "session.subagent.list",
            Scope::Session(id.to_owned()),
            crate::composer::tasks_request(id, cursor.as_deref()),
        )
        .await?;
        let page = &mut page["data"];
        tasks.extend(
            page["data"]
                .as_array_mut()
                .map(std::mem::take)
                .ok_or_else(|| io::Error::other("pending decisions are not representable"))?,
        );
        cursor = field(&page["cursor"], "next").map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    Ok(Value::Array(tasks))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hard_guardrail_cancel_cannot_interrupt_or_approve() {
        let item = Pending::parse(Kind::Guardrail,"ses_root", &json!({"id":"grq_exact","sessionID":"ses_child","rootSessionID":"ses_root","action":"shell","hardReview":true})).unwrap();
        assert!(!item.actions.contains(&"Allow for this Session"));
        let cancel = item
            .control(
                item.actions
                    .iter()
                    .position(|action| *action == "Cancel request")
                    .unwrap(),
                "",
            )
            .unwrap();
        assert_eq!(cancel.operation, "session.guardrail.request.cancel");
        assert_eq!(
            cancel.request,
            json!({"params":{"sessionID":"ses_child","requestID":"grq_exact"}})
        );
    }

    #[test]
    fn location_forms_reject_foreign_results_and_settle_only_in_the_original_workspace() {
        let location = Location {
            directory: "/work".into(),
            workspace_id: Some("wrk_a".into()),
        };
        let mut result = json!({"location":{"directory":"/work","workspaceID":"wrk_a"},"data":[
            {"id":"frm_a","sessionID":"global","title":"Choose","fields":[{"key":"ready","type":"boolean"}]},
            {"id":"frm_b","sessionID":"ses_other","title":"Foreign","fields":[]}
        ]});
        let forms = location_forms(&location, &result).unwrap();
        assert_eq!(forms.len(), 1);
        let reply = forms[0].control(0, r#"{"ready":true}"#).unwrap();
        assert_eq!(reply.operation, "session.form.reply");
        assert_eq!(reply.scope, Scope::GlobalForm(location.clone()));
        assert_eq!(
            reply.request,
            json!({"params":{"sessionID":"global","formID":"frm_a"},"payload":{"answer":{"ready":true}}})
        );
        let cancel = forms[0]
            .control(
                forms[0]
                    .actions
                    .iter()
                    .position(|action| *action == "Cancel request")
                    .unwrap(),
                "",
            )
            .unwrap();
        assert_eq!(cancel.operation, "session.form.cancel");
        assert_eq!(cancel.scope, Scope::GlobalForm(location.clone()));
        assert_eq!(
            cancel.request,
            json!({"params":{"sessionID":"global","formID":"frm_a"}})
        );
        result["location"]["workspaceID"] = json!("wrk_other");
        assert!(location_forms(&location, &result).is_err());
    }

    #[test]
    fn typed_form_and_child_replies_keep_exact_request_owners() {
        let item = Pending::parse(Kind::Form,"ses_a", &json!({"id":"frm_exact","sessionID":"ses_a","title":"Select","fields":[{"key":"count","type":"integer"}]})).unwrap();
        assert!(item.control(0, r#"{"count":"2"}"#).is_err());
        let answer = item.control(0, r#"{"count":2}"#).unwrap();
        assert_eq!(answer.operation, "session.form.reply");
        assert_eq!(
            answer.request,
            json!({"params":{"sessionID":"ses_a","formID":"frm_exact"},"payload":{"answer":{"count":2}}})
        );
        let child = Pending::parse(Kind::ChildQuestion,"ses_a", &json!({"sessionID":"ses_b","parentID":"ses_a","question":{"id":"qst_exact","text":"What next?"}})).unwrap();
        let answer = child.control(0, "/help").unwrap();
        assert_eq!(answer.operation, "session.subagent.answer");
        assert_eq!(
            answer.request,
            json!({"params":{"parentID":"ses_a","childID":"ses_b","questionID":"qst_exact"},"payload":{"text":"/help"}})
        );
    }
}
