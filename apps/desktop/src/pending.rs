use crate::{
    ui::{
        Allow, AnswerValue, Choice, Condition, Decision, FieldKind, FormAnswer, FormField,
        PendingRequest, Question, RequestKind, ReviewDecision, ReviewKind,
    },
    workspace::{
        AtRevision, INVALID_DATA, Lease, Revision, SessionData, Workspace, WorkspaceError, array,
        bounded, field, next_cursor, not_sent, optional_text, sanitize, session_params,
        session_scope, text, validate_session,
    },
};
use serde_json::{Map, Value, json};
use ycoding_protocol::v5;

#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub permissions: Vec<PendingRequest>,
    pub forms: Vec<PendingRequest>,
    pub questions: Option<Vec<PendingRequest>>,
    pub guardrails: Option<Vec<PendingRequest>>,
    pub reviews: Option<Vec<PendingRequest>>,
    pub child_questions: Vec<PendingRequest>,
}

impl Pending {
    pub fn into_rows(self) -> Vec<PendingRequest> {
        let mut rows: Vec<PendingRequest> = self
            .permissions
            .into_iter()
            .chain(self.forms)
            .chain(self.questions.into_iter().flatten())
            .chain(self.guardrails.into_iter().flatten())
            .chain(self.reviews.into_iter().flatten())
            .chain(self.child_questions)
            .collect();
        rows.sort_by_key(|item| item.created.unwrap_or(u64::MAX));
        rows
    }
}

pub(crate) enum LiveRequestEvent {
    Upsert(PendingRequest),
    Remove {
        owner_session_id: Option<String>,
        id: String,
    },
}

pub(crate) fn from_live_event(value: &Value, selected: &str) -> Option<LiveRequestEvent> {
    let event = value.get("event").unwrap_or(value);
    let kind = event
        .get("type")
        .or_else(|| event.get("typeName"))
        .and_then(Value::as_str)?;
    let data = event
        .get("properties")
        .or_else(|| event.get("data"))
        .or_else(|| event.get("payload"))
        .unwrap_or(event);
    let belongs = |item: &Value| {
        item.get("sessionID").and_then(Value::as_str) == Some(selected)
            || item.get("rootSessionID").and_then(Value::as_str) == Some(selected)
    };
    match kind {
        "permission.asked" if belongs(data) => pending_row(data, Kind::Permission)
            .ok()
            .map(LiveRequestEvent::Upsert),
        "guardrail.asked" if belongs(data) => pending_row(data, Kind::Guardrail)
            .ok()
            .map(LiveRequestEvent::Upsert),
        "question.asked" if belongs(data) => pending_row(data, Kind::Question)
            .ok()
            .map(LiveRequestEvent::Upsert),
        "form.created" | "form.asked" if belongs(data) => pending_row(data, Kind::Form)
            .ok()
            .map(LiveRequestEvent::Upsert),
        "session.review.deferred" | "session.review.deferred.1" if belongs(data) => {
            pending_row(data, Kind::Review)
                .ok()
                .map(LiveRequestEvent::Upsert)
        }
        "permission.replied"
        | "permission.cancelled"
        | "guardrail.replied"
        | "guardrail.cancelled"
        | "question.replied"
        | "question.rejected"
        | "form.replied"
        | "form.cancelled"
        | "session.review.decided"
        | "session.review.decided.1"
        | "session.review.withdrawn"
        | "session.review.withdrawn.1" => {
            let id = data
                .get("requestID")
                .or_else(|| data.get("formID"))
                .or_else(|| data.get("itemID"))
                .or_else(|| data.get("id"))
                .and_then(Value::as_str)?
                .to_owned();
            let owner_session_id = data
                .get("sessionID")
                .and_then(Value::as_str)
                .map(str::to_owned);
            Some(LiveRequestEvent::Remove {
                owner_session_id,
                id,
            })
        }
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PendingAnswer {
    pub revision: Revision,
    pub selected_session_id: String,
    pub owner_session_id: String,
    pub request_id: String,
    pub decision: Decision,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Permission,
    Form,
    Question,
    ChildQuestion,
    Guardrail,
    Review,
}

impl Kind {
    fn list(self) -> &'static str {
        match self {
            Self::Permission => "session.permission.list",
            Self::Form => "session.form.list",
            Self::Question => "session.question.list",
            Self::ChildQuestion => "session.subagent.list",
            Self::Guardrail => "session.guardrail.request.list",
            Self::Review => "session.review.list",
        }
    }

    fn scope(self, owner: &str) -> v5::scope::Target {
        if self == Self::Form {
            v5::scope::Target::Form(owner.into())
        } else {
            session_scope(owner)
        }
    }
}

impl Workspace {
    pub async fn pending(
        &self,
        id: &str,
    ) -> Result<AtRevision<SessionData<Pending>>, WorkspaceError> {
        validate_session(id)?;
        let lease = self.lease(None, false)?;
        let (permissions, forms, questions, guardrails, reviews, children) = futures_util::join!(
            self.pending_kind(&lease, id, Kind::Permission),
            self.pending_kind(&lease, id, Kind::Form),
            self.pending_kind(&lease, id, Kind::Question),
            self.pending_kind(&lease, id, Kind::Guardrail),
            self.pending_kind(&lease, id, Kind::Review),
            self.child_questions(&lease, id, None),
        );
        self.lease(Some(lease.revision), false)?;
        let nonempty = |items: Result<Vec<PendingRequest>, WorkspaceError>| {
            items.ok().filter(|items| !items.is_empty())
        };
        Ok(lease.at(SessionData {
            session_id: id.into(),
            data: Pending {
                permissions: permissions?,
                forms: forms?,
                questions: nonempty(questions),
                guardrails: nonempty(guardrails),
                reviews: nonempty(reviews),
                child_questions: children.unwrap_or_default(),
            },
        }))
    }

    async fn pending_kind(
        &self,
        lease: &Lease,
        selected: &str,
        kind: Kind,
    ) -> Result<Vec<PendingRequest>, WorkspaceError> {
        let mut params = session_params(selected);
        if kind == Kind::Permission {
            params["query"] = json!({"family":true});
        }
        let result = self
            .read(lease, kind.list(), kind.scope(selected), params)
            .await?;
        array(field(&result, "data")?)?
            .iter()
            .map(|item| {
                let row = pending_row(item, kind)?;
                validate_session(&row.owner_session_id).map_err(|_| INVALID_DATA)?;
                let family_match =
                    item.get("rootSessionID").and_then(Value::as_str) == Some(selected);
                if kind != Kind::Review && !family_match && row.owner_session_id != selected {
                    return Err(INVALID_DATA);
                }
                Ok(row)
            })
            .collect()
    }

    async fn child_questions(
        &self,
        lease: &Lease,
        selected: &str,
        exact: Option<(&str, &str)>,
    ) -> Result<Vec<PendingRequest>, WorkspaceError> {
        let record = self.session_at(lease, selected).await?;
        let parent = record.item.parent_id.as_deref();
        let owners = std::iter::once(selected).chain(parent);
        let mut rows = Vec::new();
        for owner in owners {
            let selected_child = (owner != selected).then_some(selected);
            if selected_child.is_some() && record.item.agent.as_deref() == Some("btw") {
                continue;
            }
            if let Some((child, _)) = exact
                && (selected_child.is_some_and(|selected| selected != child)
                    || (selected_child.is_none() && selected == child))
            {
                continue;
            }
            let mut cursor = None;
            let mut seen = std::collections::HashSet::new();
            let mut waiting = std::collections::HashSet::new();
            loop {
                let mut query = json!({"limit":10});
                if let Some(cursor) = cursor {
                    query["cursor"] = json!(cursor);
                }
                let result = self
                    .read(
                        lease,
                        Kind::ChildQuestion.list(),
                        session_scope(owner),
                        json!({"params":{"parentID":owner},"query":query}),
                    )
                    .await?;
                let page = field(&result, "data")?;
                let tasks = array(field(page, "data")?)?;
                if tasks.len() > 10 {
                    return Err(INVALID_DATA);
                }
                let mut found_selected = false;
                let before = rows.len();
                for task in tasks {
                    if task["state"] == "waiting" {
                        waiting.insert(text(task, "sessionID")?.to_owned());
                    }
                    found_selected |=
                        selected_child.is_some_and(|child| task["sessionID"] == child);
                    if let Some(row) = live_child_question(task, owner, selected_child)?
                        && exact.is_none_or(|(child, question)| {
                            row.owner_session_id == child && row.id == question
                        })
                    {
                        rows.push(row);
                    }
                }
                if rows.len() > before && (exact.is_some() || selected_child.is_some()) {
                    if exact.is_some() {
                        return Ok(rows);
                    }
                    break;
                }
                // The summary includes deferred and non-question waiting tasks.
                if found_selected
                    || page["summary"]["waiting"]
                        .as_u64()
                        .is_some_and(|total| waiting.len() as u64 >= total)
                {
                    break;
                }
                let Some(next) = next_cursor(page)? else {
                    break;
                };
                if !seen.insert(next.clone()) {
                    return Err(INVALID_DATA);
                }
                cursor = Some(next);
            }
        }
        Ok(rows)
    }

    pub async fn answer(&self, answer: PendingAnswer) -> Result<(), WorkspaceError> {
        validate_session(&answer.selected_session_id)?;
        validate_session(&answer.owner_session_id)?;
        if answer.request_id.is_empty()
            || answer.request_id.len() > 4096
            || answer.request_id.chars().any(char::is_control)
        {
            return Err(WorkspaceError::NotSent("Invalid pending request ID."));
        }
        let lease = self.lease(Some(answer.revision), true)?;
        let kind = match &answer.decision {
            Decision::Permission { .. } => Kind::Permission,
            Decision::Form(_) | Decision::CancelForm => Kind::Form,
            Decision::Question(_) | Decision::RejectQuestion => Kind::Question,
            Decision::ChildQuestion { .. } => Kind::ChildQuestion,
            Decision::Guardrail(_) => Kind::Guardrail,
            Decision::Review(_) => Kind::Review,
        };
        let _claim = self.claim_pending(
            &lease,
            kind.list(),
            &answer.owner_session_id,
            &answer.request_id,
        )?;
        let listed = if kind == Kind::ChildQuestion {
            let selected = &answer.selected_session_id;
            let (children, guardrails, permissions, forms) = futures_util::join!(
                self.child_questions(
                    &lease,
                    selected,
                    Some((&answer.owner_session_id, &answer.request_id))
                ),
                self.pending_kind(&lease, selected, Kind::Guardrail),
                self.pending_kind(&lease, selected, Kind::Permission),
                self.pending_kind(&lease, selected, Kind::Form),
            );
            if !guardrails.map_err(not_sent)?.is_empty()
                || permissions
                    .map_err(not_sent)?
                    .iter()
                    .any(|item| &item.owner_session_id == selected)
                || !forms.map_err(not_sent)?.is_empty()
            {
                return Err(WorkspaceError::NotSent(
                    "Resolve the pending review before answering.",
                ));
            }
            children
        } else {
            self.pending_kind(&lease, &answer.selected_session_id, kind)
                .await
        }
        .map_err(not_sent)?;
        let mut matches = listed.iter().filter(|item| {
            item.owner_session_id == answer.owner_session_id && item.id == answer.request_id
        });
        let item =
            matches
                .next()
                .filter(|_| matches.next().is_none())
                .ok_or(WorkspaceError::NotSent(
                    "This request is no longer pending for the listed Session.",
                ))?;
        let owner = &item.owner_session_id;
        let id = &item.id;
        if let (
            Decision::ChildQuestion {
                parent_id: expected_parent,
                text,
            },
            RequestKind::ChildQuestion { parent_id },
        ) = (&answer.decision, &item.kind)
        {
            if parent_id != expected_parent
                || text.trim().is_empty()
                || text.encode_utf16().count() > 65_536
            {
                return Err(WorkspaceError::NotSent("Enter a valid answer."));
            }
            return self.mutate(
                &lease,
                "session.subagent.answer",
                session_scope(parent_id),
                json!({"params":{"parentID":parent_id,"childID":owner,"questionID":id},"payload":{"text":text}}),
            ).await.map(drop);
        }
        let (operation, input) = match (answer.decision, &item.kind) {
            (Decision::Permission { reply, message }, RequestKind::Permission { .. }) => {
                let mut payload = json!({"reply":allow(reply)});
                if let Some(message) = message {
                    check_text(&message)?;
                    payload["message"] = json!(message);
                }
                (
                    "session.permission.reply",
                    json!({"params":{"sessionID":owner,"requestID":id},"payload":payload}),
                )
            }
            (Decision::Form(answer), RequestKind::Form(fields)) => (
                "session.form.reply",
                json!({"params":{"sessionID":owner,"formID":id},"payload":{"answer":form_answer(answer, fields)?}}),
            ),
            (Decision::CancelForm, RequestKind::Form(_)) => (
                "session.form.cancel",
                json!({"params":{"sessionID":owner,"formID":id}}),
            ),
            (Decision::Question(answers), RequestKind::Question(questions)) => (
                "session.question.reply",
                json!({"params":{"sessionID":owner,"requestID":id},"payload":{"answers":question_answers(answers, questions)?}}),
            ),
            (Decision::RejectQuestion, RequestKind::Question(_)) => (
                "session.question.reject",
                json!({"params":{"sessionID":owner,"requestID":id}}),
            ),
            (Decision::Guardrail(reply), RequestKind::Guardrail) => (
                "session.guardrail.request.reply",
                json!({"params":{"sessionID":owner,"requestID":id},"payload":{"reply":allow(reply)}}),
            ),
            (Decision::Review(decision), RequestKind::Review(review)) => (
                "session.review.decide",
                json!({"params":{"sessionID":owner,"itemID":id},"payload":{"decision":review_answer(decision,review)?}}),
            ),
            _ => {
                return Err(WorkspaceError::NotSent(
                    "The decision does not match the listed request.",
                ));
            }
        };
        self.mutate(&lease, operation, kind.scope(owner), input)
            .await
            .map(drop)
    }

    pub async fn recover_guardrail(
        &self,
        revision: Revision,
        owner_session_id: &str,
        request_id: &str,
        choice: GuardrailRecovery,
    ) -> Result<(), WorkspaceError> {
        validate_session(owner_session_id)?;
        let lease = self.lease(Some(revision), true)?;
        let _claim =
            self.claim_pending(&lease, Kind::Guardrail.list(), owner_session_id, request_id)?;
        let items = self
            .pending_kind(&lease, owner_session_id, Kind::Guardrail)
            .await
            .map_err(not_sent)?;
        let mut matches = items
            .iter()
            .filter(|item| item.id == request_id && item.owner_session_id == owner_session_id);
        let item =
            matches
                .next()
                .filter(|_| matches.next().is_none())
                .ok_or(WorkspaceError::NotSent(
                    "This guardrail request is no longer pending.",
                ))?;
        let operation = match choice {
            GuardrailRecovery::Cancel => "session.guardrail.request.cancel",
            GuardrailRecovery::Retry => "session.guardrail.request.retry",
        };
        self.mutate(
            &lease,
            operation,
            session_scope(&item.owner_session_id),
            json!({"params":{"sessionID":item.owner_session_id,"requestID":item.id}}),
        )
        .await
        .map(drop)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardrailRecovery {
    Cancel,
    Retry,
}

fn live_child_question(
    item: &Value,
    parent: &str,
    selected_child: Option<&str>,
) -> Result<Option<PendingRequest>, WorkspaceError> {
    let child = text(item, "sessionID")?;
    if text(item, "parentID")? != parent || validate_session(child).is_err() || child == parent {
        return Err(INVALID_DATA);
    }
    if item["state"] != "waiting" || selected_child.is_some_and(|selected| selected != child) {
        return Ok(None);
    }
    let question = &item["question"];
    if question.is_null() || question["deferred"] == true {
        return Ok(None);
    }
    let id = text(question, "id")?;
    let created = question
        .get("time")
        .or_else(|| question.get("created"))
        .and_then(Value::as_u64)
        .or_else(|| item["time"]["updated"].as_u64());
    let question = text(question, "text")?;
    let agent = text(item, "agent")?;
    Ok(Some(PendingRequest {
        id: id.into(),
        owner_session_id: child.into(),
        title: agent.into(),
        details: crate::ui::DisplayValue::Text(question.into()),
        kind: RequestKind::ChildQuestion {
            parent_id: parent.into(),
        },
        created,
    }))
}

fn pending_row(item: &Value, kind: Kind) -> Result<PendingRequest, WorkspaceError> {
    let owner_session_id = text(item, "sessionID")?.to_owned();
    let id = bounded(
        text(item, if kind == Kind::Review { "itemID" } else { "id" })?,
        4096,
    )?;
    let has_save = |value: &Value| {
        value.get("save").is_some_and(|save| {
            !save.is_null() && save.as_array().is_none_or(|items| !items.is_empty())
        })
    };
    let (title, kind, details) = match kind {
        Kind::Permission => (
            text(item, "action")?.into(),
            RequestKind::Permission {
                allow_always: has_save(item),
            },
            pick(item, &["action", "resources", "save", "directories"]),
        ),
        Kind::Form => (
            text(item, "title")?.into(),
            RequestKind::Form(form_fields(field(item, "fields")?)?),
            form_purpose(item),
        ),
        Kind::Question => (
            "Question".into(),
            RequestKind::Question(questions(field(item, "questions")?)?),
            Value::Null,
        ),
        Kind::Guardrail => (
            text(item, "action")?.into(),
            RequestKind::Guardrail,
            pick(
                item,
                &[
                    "reason",
                    "ruleIDs",
                    "action",
                    "resources",
                    "directories",
                    "risk",
                ],
            ),
        ),
        Kind::ChildQuestion => return Err(INVALID_DATA),
        Kind::Review => {
            let payload = field(item, "payload")?;
            let (title, review, details) = match text(payload, "type")? {
                "form" => (
                    text(payload, "title")?.into(),
                    ReviewKind::Form(form_fields(field(payload, "fields")?)?),
                    form_purpose(payload),
                ),
                "question" => (
                    "Review question".into(),
                    ReviewKind::Question(questions(field(payload, "questions")?)?),
                    Value::Null,
                ),
                "subagent_question" => (
                    "Review subagent question".into(),
                    ReviewKind::SubagentQuestion,
                    pick(payload, &["text"]),
                ),
                "guardrail" => (
                    text(payload, "action")?.into(),
                    ReviewKind::Guardrail,
                    pick(
                        payload,
                        &[
                            "reason",
                            "ruleIDs",
                            "action",
                            "resources",
                            "directories",
                            "risk",
                        ],
                    ),
                ),
                "permission" => (
                    text(payload, "action")?.into(),
                    ReviewKind::Permission {
                        allow_always: has_save(payload),
                    },
                    pick(payload, &["action", "resources", "save", "directories"]),
                ),
                "recovery" => {
                    let mut details = pick(payload, &["tools"]);
                    if let (Some(map), Some(reason)) = (details.as_object_mut(), item.get("reason"))
                    {
                        map.insert("reason".into(), reason.clone());
                    }
                    ("Interrupted work".into(), ReviewKind::Recovery, details)
                }
                _ => return Err(INVALID_DATA),
            };
            (title, RequestKind::Review(review), details)
        }
    };
    Ok(PendingRequest {
        id,
        owner_session_id,
        title,
        kind,
        details: display(sanitize(&details)),
        created: item.get("created").and_then(Value::as_u64),
    })
}

fn form_purpose(form: &Value) -> Value {
    form.get("metadata")
        .filter(|metadata| metadata.get("kind").and_then(Value::as_str) == Some("question"))
        .map_or(Value::Null, |metadata| pick(metadata, &["kind"]))
}

fn pick(value: &Value, keys: &[&str]) -> Value {
    Value::Object(
        keys.iter()
            .filter_map(|key| value.get(*key).map(|value| ((*key).into(), value.clone())))
            .collect(),
    )
}

pub(crate) fn display(value: Value) -> crate::ui::DisplayValue {
    use crate::ui::DisplayValue;
    match value {
        Value::Null => DisplayValue::Empty,
        Value::String(text) => DisplayValue::Text(text),
        Value::Bool(flag) => DisplayValue::Flag(flag),
        Value::Number(number) => DisplayValue::Number(number.as_f64().unwrap_or_default()),
        Value::Array(items) => DisplayValue::List(items.into_iter().map(display).collect()),
        Value::Object(entries) => DisplayValue::Fields(
            entries
                .into_iter()
                .map(|(key, value)| (key, display(value)))
                .collect(),
        ),
    }
}

fn optional_bool(value: &Value, key: &str, default: bool) -> Result<bool, WorkspaceError> {
    value
        .get(key)
        .map_or(Ok(default), |v| v.as_bool().ok_or(INVALID_DATA))
}

fn questions(value: &Value) -> Result<Vec<Question>, WorkspaceError> {
    array(value)?
        .iter()
        .map(|question| {
            let choices = array(field(question, "options")?)?
                .iter()
                .map(|option| {
                    let label = text(option, "label")?.to_owned();
                    Ok(Choice {
                        value: label.clone(),
                        label,
                    })
                })
                .collect::<Result<_, WorkspaceError>>()?;
            Ok(Question {
                title: text(question, "question")?.into(),
                choices,
                multiple: optional_bool(question, "multiple", false)?,
                custom: optional_bool(question, "custom", true)?,
            })
        })
        .collect()
}

fn form_fields(value: &Value) -> Result<Vec<FormField>, WorkspaceError> {
    array(value)?
        .iter()
        .map(|item| {
            let key = text(item, "key")?.to_owned();
            let kind = match text(item, "type")? {
                "string" if item.get("options").is_none() => FieldKind::Text,
                "string" | "multiselect" => {
                    let options = array(field(item, "options")?)?
                        .iter()
                        .map(|option| {
                            Ok(Choice {
                                value: text(option, "value")?.into(),
                                label: text(option, "label")?.into(),
                            })
                        })
                        .collect::<Result<_, WorkspaceError>>()?;
                    FieldKind::Choice {
                        options,
                        multiple: text(item, "type")? == "multiselect",
                        custom: optional_bool(item, "custom", false)?,
                    }
                }
                "number" => FieldKind::Number { integer: false },
                "integer" => FieldKind::Number { integer: true },
                "boolean" => FieldKind::Boolean,
                "external" => FieldKind::External,
                _ => return Err(INVALID_DATA),
            };
            let when = item
                .get("when")
                .map(|conditions| {
                    array(conditions)?
                        .iter()
                        .map(|when| {
                            let value = match field(when, "value")? {
                                Value::String(text) => AnswerValue::Text(text.clone()),
                                Value::Bool(flag) => AnswerValue::Boolean(*flag),
                                Value::Number(number) => {
                                    AnswerValue::Number(number.as_f64().ok_or(INVALID_DATA)?)
                                }
                                _ => return Err(INVALID_DATA),
                            };
                            let equals = match text(when, "op")? {
                                "eq" => true,
                                "neq" => false,
                                _ => return Err(INVALID_DATA),
                            };
                            Ok(Condition {
                                key: text(when, "key")?.into(),
                                equals,
                                value,
                            })
                        })
                        .collect::<Result<Vec<_>, WorkspaceError>>()
                })
                .transpose()?
                .unwrap_or_default();
            Ok(FormField {
                title: optional_text(item, "title")?.unwrap_or_else(|| key.clone()),
                key,
                description: optional_text(item, "description")?,
                required: optional_bool(item, "required", false)?,
                when,
                kind,
            })
        })
        .collect()
}

fn check_text(text: &str) -> Result<(), WorkspaceError> {
    if text.len() > 4096 {
        return Err(WorkspaceError::NotSent(
            "An answer exceeds 4096 UTF-8 bytes.",
        ));
    }
    Ok(())
}

fn allow(reply: Allow) -> &'static str {
    match reply {
        Allow::Once => "once",
        Allow::Always => "always",
        Allow::Reject => "reject",
    }
}

fn form_answer(answer: FormAnswer, fields: &[FormField]) -> Result<Value, WorkspaceError> {
    let mut result = Map::new();
    let mismatch = WorkspaceError::NotSent("An answer does not match its listed form field.");
    for (key, answer) in answer {
        check_text(&key)?;
        let field = fields
            .iter()
            .find(|field| field.key == key)
            .ok_or(mismatch.clone())?;
        let value = match (answer, &field.kind) {
            (AnswerValue::Text(value), FieldKind::Text) => {
                check_text(&value)?;
                json!(value)
            }
            (
                AnswerValue::Text(value),
                FieldKind::Choice {
                    options,
                    multiple: false,
                    custom,
                },
            ) if *custom || options.iter().any(|option| option.value == value) => {
                check_text(&value)?;
                json!(value)
            }
            (AnswerValue::Number(value), FieldKind::Number { integer })
                if value.is_finite() && (!integer || value.fract() == 0.0) =>
            {
                json!(value)
            }
            (AnswerValue::Boolean(value), FieldKind::Boolean) => json!(value),
            (
                AnswerValue::Choices(values),
                FieldKind::Choice {
                    options,
                    multiple: true,
                    custom,
                },
            ) if *custom
                || values
                    .iter()
                    .all(|value| options.iter().any(|option| option.value == *value)) =>
            {
                for value in &values {
                    check_text(value)?;
                }
                json!(values)
            }
            _ => return Err(mismatch),
        };
        result.insert(key, value);
    }
    Ok(Value::Object(result))
}

fn question_answers(
    answers: Vec<Vec<String>>,
    questions: &[Question],
) -> Result<Value, WorkspaceError> {
    if answers.len() != questions.len()
        || answers.iter().zip(questions).any(|(answers, question)| {
            (!question.multiple && answers.len() > 1)
                || answers.iter().any(|answer| {
                    !question.custom
                        && !question
                            .choices
                            .iter()
                            .any(|choice| choice.value == *answer)
                })
        })
    {
        return Err(WorkspaceError::NotSent(
            "The answers do not match the listed questions.",
        ));
    }
    for value in answers.iter().flatten() {
        check_text(value)?;
    }
    Ok(json!(answers))
}

fn review_answer(decision: ReviewDecision, kind: &ReviewKind) -> Result<Value, WorkspaceError> {
    Ok(match (decision, kind) {
        (ReviewDecision::Permission(reply), ReviewKind::Permission { .. }) => {
            json!({"kind":"permission","reply":allow(reply)})
        }
        (ReviewDecision::Guardrail(reply), ReviewKind::Guardrail) => {
            json!({"kind":"guardrail","reply":allow(reply)})
        }
        (ReviewDecision::Form(answer), ReviewKind::Form(fields)) => {
            json!({"kind":"question","answers":form_answer(answer,fields)?})
        }
        (ReviewDecision::Question(answers), ReviewKind::Question(questions)) => {
            json!({"kind":"question","answers":question_answers(answers,questions)?})
        }
        (ReviewDecision::SubagentQuestion(answer), ReviewKind::SubagentQuestion) => {
            check_text(&answer)?;
            json!({"kind":"subagent_question","text":answer})
        }
        (ReviewDecision::DismissQuestion, ReviewKind::Question(_) | ReviewKind::Form(_)) => {
            json!({"kind":"question","dismissed":true})
        }
        (ReviewDecision::DismissSubagentQuestion, ReviewKind::SubagentQuestion) => {
            json!({"kind":"subagent_question","dismissed":true})
        }
        (ReviewDecision::ContinueRecovery, ReviewKind::Recovery) => {
            json!({"kind":"recovery","choice":"continue"})
        }
        (ReviewDecision::StopRecovery, ReviewKind::Recovery) => {
            json!({"kind":"recovery","choice":"stop"})
        }
        _ => {
            return Err(WorkspaceError::NotSent(
                "The decision does not match the listed review.",
            ));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(metadata: Value) -> PendingRequest {
        pending_row(
            &serde_json::json!({
                "id": "frm_1",
                "sessionID": "ses_a",
                "title": "Questions",
                "metadata": metadata,
                "fields": [{ "key": "q0", "type": "string" }],
            }),
            Kind::Form,
        )
        .expect("form row")
    }

    #[test]
    fn a_form_keeps_only_whether_it_asks_a_plain_question() {
        assert!(form(serde_json::json!({ "kind": "question", "source": {} })).is_question_form());
        assert!(!form(serde_json::json!({ "kind": "release" })).is_question_form());
        assert!(!form(Value::Null).is_question_form());
    }
}
