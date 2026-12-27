use crate::{
    terminal::{Editor, Key},
    wire::{self, field},
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, io};
use ycoding_client::{Client, Error as ClientError, Location, Scope};
use ycoding_protocol::connection::ProtocolError;

const RESTART_RECOVERY_QUESTION_PREFIX: &str =
    "The service restarted while these tool calls were running:";
const RESTART_RECOVERY_QUESTION_CUE: &str =
    "Await a Continue or Stop decision through the review box.";

pub(crate) fn is_restart_recovery_question_text(text: &str) -> bool {
    text.starts_with(RESTART_RECOVERY_QUESTION_PREFIX)
        && text.contains(RESTART_RECOVERY_QUESTION_CUE)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum Kind {
    Guardrail,
    Permission,
    Form,
    Question,
    Review,
    ChildQuestion,
}

impl Kind {
    pub(crate) const ALL: [Self; 6] = [
        Self::Guardrail,
        Self::Permission,
        Self::Form,
        Self::Question,
        Self::Review,
        Self::ChildQuestion,
    ];

    pub(crate) fn for_event(event: &str) -> Option<Self> {
        Some(match event {
            event if event.starts_with("guardrail.") => Self::Guardrail,
            event if event.starts_with("permission.") => Self::Permission,
            event if event.starts_with("form.") => Self::Form,
            event if event.starts_with("question.") => Self::Question,
            event if event.starts_with("session.review.") => Self::Review,
            "session.task.updated" => Self::ChildQuestion,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) struct Identity {
    pub(crate) kind: Kind,
    owner: String,
    id: String,
    child: Option<String>,
}

impl Identity {
    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn child(&self) -> Option<&str> {
        self.child.as_deref()
    }

    pub(crate) fn owner_session(&self) -> Option<&str> {
        (!self.owner.is_empty() && self.owner != "global").then_some(self.owner.as_str())
    }

    pub(crate) fn child_session(&self) -> Option<&str> {
        self.child
            .as_deref()
            .filter(|id| !id.is_empty() && *id != "global")
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Pending {
    pub identity: Identity,
    pub title: String,
    pub detail: Vec<(&'static str, String)>,
    pub session: String,
    pub actions: Vec<&'static str>,
    pub plain_answer: bool,
    pub location: Option<Location>,
    source: Value,
}

#[derive(PartialEq, Eq)]
pub(crate) struct Call {
    pub operation: &'static str,
    pub scope: Scope,
    pub request: Value,
}

pub(crate) struct Choice {
    pub label: String,
    pub description: Option<String>,
    pub selected: bool,
    pub other: bool,
}

pub(crate) struct Structured {
    form: bool,
    fields: Vec<Value>,
    answers: Vec<Option<Value>>,
    editors: Vec<Editor>,
    assessment: Option<Value>,
    index: usize,
    option: usize,
}

impl Structured {
    pub(crate) fn external_url(&self) -> Option<String> {
        let item = self.fields.get(self.index)?;
        if !self.form || item["type"] != "external" {
            return None;
        }
        let raw = field(item, "url")?;
        if raw.chars().any(char::is_control) {
            return None;
        }
        let url = url::Url::parse(raw).ok()?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return None;
        }
        Some(url.into())
    }
    fn visible(&self) -> Vec<usize> {
        if !self.form {
            return (0..self.fields.len()).collect();
        }
        let mut answers = serde_json::Map::new();
        let mut visible = Vec::new();
        for (index, (item, value)) in self.fields.iter().zip(&self.answers).enumerate() {
            let active = list(&item["when"]).iter().all(|condition| {
                let Some(previous) = condition
                    .get("key")
                    .and_then(Value::as_str)
                    .and_then(|key| answers.get(key))
                else {
                    return false;
                };
                let hit = previous == &condition["value"]
                    || previous
                        .as_array()
                        .is_some_and(|values: &Vec<Value>| values.contains(&condition["value"]));
                if condition["op"] == "eq" { hit } else { !hit }
            });
            if active {
                visible.push(index);
                if let (Some(key), Some(value)) = (field(item, "key"), value) {
                    answers.insert(key.into(), value.clone());
                }
            }
        }
        visible
    }

    fn select_field(&mut self, next: usize) {
        self.index = next;
        let options = self.options();
        self.option = self.answers[self.index]
            .as_ref()
            .and_then(|answer| options.iter().position(|(_, value)| value == answer))
            .unwrap_or_else(|| {
                if self.custom()
                    && !options.is_empty()
                    && !self.editors[self.index].text().is_empty()
                {
                    options.len()
                } else {
                    0
                }
            });
    }

    fn options(&self) -> Vec<(String, Value)> {
        let Some(item) = self.fields.get(self.index) else {
            return Vec::new();
        };
        if self.form && item["type"] == "boolean" {
            return vec![("Yes".into(), json!(true)), ("No".into(), json!(false))];
        }
        if self.form && item["type"] == "external" {
            return vec![("I completed the external action".into(), json!(true))];
        }
        list(&item["options"])
            .iter()
            .filter_map(|option| {
                let value = if self.form {
                    field(option, "value")?
                } else {
                    field(option, "label")?
                };
                Some((
                    field(option, "label").unwrap_or(value).to_owned(),
                    json!(value),
                ))
            })
            .collect()
    }

    fn custom(&self) -> bool {
        let Some(item) = self.fields.get(self.index) else {
            return false;
        };
        if self.form {
            match field(item, "type") {
                Some("string") if item.get("options").is_none() => true,
                Some("number" | "integer") => true,
                Some("string" | "multiselect") => item["custom"] == true,
                _ => false,
            }
        } else {
            item["custom"] != false
        }
    }

    pub(crate) fn key(&mut self, key: Key) {
        if self.fields.is_empty() {
            return;
        }
        let options = self.options();
        let count = options.len() + usize::from(self.custom() && !options.is_empty());
        match key {
            Key::Ctrl('n') => {
                if let Some(index) = self.visible().into_iter().find(|index| *index > self.index) {
                    self.select_field(index);
                }
            }
            Key::Ctrl('p') => {
                if let Some(index) = self
                    .visible()
                    .into_iter()
                    .rev()
                    .find(|index| *index < self.index)
                {
                    self.select_field(index);
                }
            }
            Key::Up if count > 0 => self.option = self.option.saturating_sub(1),
            Key::Down if count > 0 => self.option = (self.option + 1).min(count - 1),
            Key::Char(' ') | Key::Enter if self.option < options.len() => {
                let value = options[self.option].1.clone();
                let multiple = if self.form {
                    self.fields[self.index]["type"] == "multiselect"
                } else {
                    self.fields[self.index]["multiple"] == true
                };
                if multiple {
                    let mut values = self.answers[self.index]
                        .take()
                        .and_then(|value| value.as_array().cloned())
                        .unwrap_or_default();
                    if let Some(pos) = values.iter().position(|item| *item == value) {
                        values.remove(pos);
                    } else {
                        values.push(value);
                    }
                    self.answers[self.index] = Some(json!(values));
                } else if self.form {
                    self.answers[self.index] = Some(value);
                } else {
                    self.answers[self.index] = Some(json!([value]));
                }
            }
            key if self.custom() && (options.is_empty() || self.option == options.len()) => {
                let previous = self.editors[self.index].text().clone();
                self.editors[self.index].edit(if key == Key::Enter { Key::Newline } else { key });
                let text = &self.editors[self.index].text();
                let kind = field(&self.fields[self.index], "type");
                let multiple = (self.form && kind == Some("multiselect"))
                    || (!self.form && self.fields[self.index]["multiple"] == true);
                self.answers[self.index] = if multiple {
                    let mut values = self.answers[self.index]
                        .take()
                        .and_then(|value| value.as_array().cloned())
                        .unwrap_or_default();
                    if !previous.is_empty() {
                        values.retain(|value| value.as_str() != Some(&previous));
                    }
                    if !text.is_empty() && !values.iter().any(|value| value.as_str() == Some(text))
                    {
                        values.push(json!(text));
                    }
                    Some(json!(values))
                } else if text.is_empty() {
                    None
                } else if self.form && kind == Some("integer") {
                    text.parse::<i64>()
                        .ok()
                        .filter(|value| value.unsigned_abs() <= 9_007_199_254_740_991)
                        .map(|value| json!(value))
                } else if self.form && kind == Some("number") {
                    text.parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite())
                        .map(|value| json!(value))
                } else if self.form {
                    Some(json!(text))
                } else {
                    Some(json!([text]))
                };
            }
            _ => {}
        }
    }

    pub(crate) fn context(&self) -> String {
        if self.form {
            let visible = self.visible();
            let at = visible
                .iter()
                .position(|&index| index == self.index)
                .unwrap_or(0);
            return format!("field {} of {}", at + 1, visible.len().max(1));
        }
        if self.options().is_empty() {
            "free text".into()
        } else if self.multiple() {
            "choose any".into()
        } else {
            "choose one".into()
        }
    }

    pub(crate) fn prompt(&self) -> Vec<String> {
        let Some(item) = self.fields.get(self.index) else {
            return vec!["No fields".into()];
        };
        let mut lines = Vec::new();
        if self.form {
            let question = field(item, "title").or_else(|| field(item, "key"));
            lines.push(question.unwrap_or("Answer").to_owned());
        } else {
            let header = field(item, "header").filter(|value| !value.is_empty());
            let question = field(item, "question").filter(|value| !value.is_empty());
            match (header, question) {
                (Some(header), Some(question)) if header != question => {
                    lines.push(header.to_owned());
                    lines.push(question.to_owned());
                }
                (Some(text), _) | (None, Some(text)) => lines.push(text.to_owned()),
                (None, None) => lines.push("Answer".into()),
            }
        }
        if let Some(description) = field(item, "description") {
            lines.push(description.into());
        }
        if item["type"] == "external"
            && let Some(url) = field(item, "url")
        {
            lines.push(url.into());
            if self.external_url().is_some() {
                lines.push("Ctrl+O open in browser".into());
            }
        }
        lines
    }

    pub(crate) fn constraints(&self) -> Option<String> {
        if !self.form {
            return None;
        }
        let item = self.fields.get(self.index)?;
        let mut parts = Vec::new();
        match field(item, "type") {
            Some("number" | "integer") => {
                if let Some(min) = item.get("minimum").filter(|v| v.is_number()) {
                    parts.push(format!("min {min}"));
                }
                if let Some(max) = item.get("maximum").filter(|v| v.is_number()) {
                    parts.push(format!("max {max}"));
                }
            }
            Some("string") => {
                if let Some(min) = item["minLength"].as_u64() {
                    parts.push(format!("min {min} chars"));
                }
                if let Some(max) = item["maxLength"].as_u64() {
                    parts.push(format!("max {max} chars"));
                }
            }
            Some("multiselect") => {
                if let Some(min) = item["minItems"].as_u64() {
                    parts.push(format!("min {min} selected"));
                }
                if let Some(max) = item["maxItems"].as_u64() {
                    parts.push(format!("max {max} selected"));
                }
            }
            _ => {}
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    fn field_assessment(&self) -> Option<&Value> {
        let assessment = self.assessment.as_ref()?;
        let fields = assessment["fields"].as_array()?;
        let item = self.fields.get(self.index)?;
        if self.form {
            let key = field(item, "key")?;
            fields.iter().find(|entry| field(entry, "key") == Some(key))
        } else {
            fields.get(self.index)
        }
    }

    pub(crate) fn assessment_note(&self) -> Option<String> {
        let assessment = self.assessment.as_ref()?;
        let mut parts = Vec::new();
        if let Some(mode) = field(assessment, "mode") {
            parts.push(format!("Answers {}", mode.replace('_', " ")));
        }
        if let Some(entry) = self.field_assessment() {
            let reason = field(entry, "reason");
            match field(entry, "status") {
                Some("not_assessed") if reason.is_some() => {}
                Some(status) => parts.push(status.replace('_', " ")),
                None => {}
            }
            if let Some(reason) = reason {
                parts.push(reason.to_owned());
            }
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    pub(crate) fn multiple(&self) -> bool {
        self.fields.get(self.index).is_some_and(|item| {
            if self.form {
                item["type"] == "multiselect"
            } else {
                item["multiple"] == true
            }
        })
    }

    pub(crate) fn free_text(&self) -> Option<(&Editor, bool, Option<usize>)> {
        if !self.custom() {
            return None;
        }
        let options = self.options().len();
        Some((
            self.editors.get(self.index)?,
            self.option == options,
            (options > 0).then_some(options),
        ))
    }

    pub(crate) fn choices(&self) -> (Vec<Choice>, usize) {
        let Some(item) = self.fields.get(self.index) else {
            return (Vec::new(), 0);
        };
        let answer = self.answers[self.index].as_ref();
        let chosen = |value: &Value| {
            answer.is_some_and(|answer| {
                answer == value || answer.as_array().is_some_and(|items| items.contains(value))
            })
        };
        let options = self.options();
        let grades = self
            .field_assessment()
            .and_then(|entry| entry["grades"].as_array());
        let grade_note = |value: &Value, label: &str| {
            let grade = grades?.iter().find(|grade| {
                grade.get("choice") == Some(value) || grade["choice"].as_str() == Some(label)
            })?;
            let confidence = grade["confidence"]
                .as_f64()
                .filter(|v| v.is_finite())
                .map(|v| format!("{}%", (v * 100.0).round() as i64));
            let evidence = field(grade, "evidence");
            match (confidence, evidence) {
                (Some(pct), Some(ev)) => Some(format!("{pct} · {ev}")),
                (Some(pct), None) => Some(pct),
                (None, Some(ev)) => Some(ev.to_owned()),
                (None, None) => None,
            }
        };
        let mut choices: Vec<_> = options
            .iter()
            .enumerate()
            .map(|(index, (label, value))| {
                let base = item["options"]
                    .get(index)
                    .and_then(|option| field(option, "description"))
                    .map(str::to_owned);
                let description = match (base, grade_note(value, label)) {
                    (Some(base), Some(grade)) => Some(format!("{base} · {grade}")),
                    (Some(base), None) => Some(base),
                    (None, Some(grade)) => Some(grade),
                    (None, None) => None,
                };
                Choice {
                    label: label.clone(),
                    description,
                    selected: chosen(value),
                    other: false,
                }
            })
            .collect();
        if self.custom() && !options.is_empty() {
            let text = self.editors[self.index].text();
            choices.push(Choice {
                label: "Other".into(),
                description: None,
                selected: !text.is_empty() && chosen(&json!(text)),
                other: true,
            });
        }
        (choices, self.option)
    }

    pub(crate) fn pick(&mut self, option: usize) {
        let options = self.options().len();
        if option > options || (option == options && !self.custom()) {
            return;
        }
        self.option = option;
        if option < options {
            self.key(Key::Char(' '));
        }
    }

    pub(crate) fn field_count(&self) -> usize {
        self.visible().len()
    }

    pub(crate) fn placeholder(&self) -> &'static str {
        let Some(item) = self.fields.get(self.index) else {
            return "Type answer…";
        };
        match field(item, "type").filter(|_| self.form) {
            Some("number") => "Type number…",
            Some("integer") => "Type whole number…",
            _ => "Type answer…",
        }
    }

    pub(crate) fn answer(&self) -> io::Result<String> {
        if !self.form {
            return Ok(Value::Array(
                self.answers
                    .iter()
                    .map(|answer| answer.clone().unwrap_or_else(|| json!([])))
                    .collect(),
            )
            .to_string());
        }
        let mut answer = serde_json::Map::new();
        for (index, (item, value)) in self.fields.iter().zip(&self.answers).enumerate() {
            let active = list(&item["when"]).iter().all(|condition| {
                let Some(previous) = condition
                    .get("key")
                    .and_then(Value::as_str)
                    .and_then(|key| answer.get(key))
                else {
                    return false;
                };
                let hit = previous == &condition["value"]
                    || previous
                        .as_array()
                        .is_some_and(|values: &Vec<Value>| values.contains(&condition["value"]));
                if condition["op"] == "eq" { hit } else { !hit }
            });
            if !active {
                continue;
            }
            let Some(key) = field(item, "key") else {
                continue;
            };
            if item["type"] == "external" && value.as_ref() != Some(&json!(true)) {
                return Err(io::Error::other(
                    "Complete and acknowledge the external action before submitting",
                ));
            }
            if matches!(field(item, "type"), Some("number" | "integer"))
                && !self.editors[index].text().is_empty()
                && value.is_none()
            {
                return Err(io::Error::other(format!(
                    "{} requires a valid number",
                    field(item, "title").unwrap_or(key)
                )));
            }
            if item["required"] == true
                && value.as_ref().is_some_and(|value| {
                    value.as_str() == Some("") || value.as_array().is_some_and(Vec::is_empty)
                })
            {
                return Err(io::Error::other(format!(
                    "{} is required",
                    field(item, "title").unwrap_or(key)
                )));
            }
            if let Some(value) = value {
                let label = field(item, "title").unwrap_or(key);
                let invalid = match field(item, "type") {
                    Some("number" | "integer") => value.as_f64().is_some_and(|number| {
                        item["minimum"]
                            .as_f64()
                            .is_some_and(|minimum| number < minimum)
                            || item["maximum"]
                                .as_f64()
                                .is_some_and(|maximum| number > maximum)
                    }),
                    Some("string") => value.as_str().is_some_and(|text| {
                        let length = text.encode_utf16().count() as u64;
                        item["minLength"].as_u64().is_some_and(|min| length < min)
                            || item["maxLength"].as_u64().is_some_and(|max| length > max)
                    }),
                    Some("multiselect") => value.as_array().is_some_and(|values| {
                        item["minItems"]
                            .as_u64()
                            .is_some_and(|min| (values.len() as u64) < min)
                            || item["maxItems"]
                                .as_u64()
                                .is_some_and(|max| values.len() as u64 > max)
                    }),
                    _ => false,
                };
                if invalid {
                    return Err(io::Error::other(format!(
                        "{label} is outside its allowed range"
                    )));
                }
                answer.insert(key.into(), value.clone());
            } else if item["required"] == true {
                return Err(io::Error::other(format!(
                    "{} is required",
                    field(item, "title").unwrap_or(key)
                )));
            }
        }
        Ok(Value::Object(answer).to_string())
    }
}

impl Pending {
    pub(crate) fn structured(&self) -> Option<Structured> {
        let content = if self.identity.kind == Kind::Review {
            &self.source["payload"]
        } else {
            &self.source
        };
        let form = self.identity.kind == Kind::Form
            || (self.identity.kind == Kind::Review && content["type"] == "form");
        let question = self.identity.kind == Kind::Question
            || (self.identity.kind == Kind::Review && content["type"] == "question");
        if !form && !question {
            return None;
        }
        let fields = list(if form {
            &content["fields"]
        } else {
            &content["questions"]
        })
        .to_vec();
        let answers = fields
            .iter()
            .map(|field| field.get("default").cloned())
            .collect();
        let editors = fields
            .iter()
            .map(|field| {
                let mut editor = Editor::default();
                if let Some(value) = field.get("default") {
                    if let Some(value) = value.as_str() {
                        editor.insert(value);
                    } else if value.is_number() {
                        editor.insert(&value.to_string());
                    }
                }
                editor
            })
            .collect();
        let mut result = Structured {
            form,
            fields,
            answers,
            editors,
            assessment: content.get("assessment").cloned(),
            index: 0,
            option: 0,
        };
        if let Some(index) = result.visible().first().copied() {
            result.select_field(index);
        }
        Some(result)
    }

    fn content(&self) -> &Value {
        if self.is_review() {
            &self.source["payload"]
        } else {
            &self.source
        }
    }

    pub(crate) fn category(&self) -> &str {
        match self.identity.kind {
            Kind::Review => field(self.content(), "type").unwrap_or_default(),
            Kind::Guardrail => "guardrail",
            Kind::Permission => "permission",
            Kind::Form => "form",
            Kind::Question => "question",
            Kind::ChildQuestion => "subagent_question",
        }
    }

    pub(crate) fn kind_label(&self) -> &'static str {
        match self.category() {
            "guardrail" => "Guardrail",
            "permission" => "Permission",
            "form" => "Form",
            "subagent_question" => "Subagent question",
            "recovery" => "Restart recovery",
            _ => "Question",
        }
    }

    pub(crate) fn context(&self) -> Option<String> {
        let content = self.content();
        match self.category() {
            "guardrail" => list(&content["ruleIDs"])
                .iter()
                .find_map(Value::as_str)
                .map(str::to_owned),
            "permission" => field(content, "action").map(str::to_owned),
            "subagent_question" => Some("free text".into()),
            _ => None,
        }
    }

    pub(crate) fn same_content(&self, other: &Self) -> bool {
        self.source == other.source
    }
    pub(crate) fn is_review(&self) -> bool {
        self.identity.kind == Kind::Review
    }

    pub(crate) fn review_key(&self) -> Option<(&str, &str)> {
        self.is_review()
            .then_some((&self.identity.id, &self.identity.owner))
    }

    pub(crate) fn created(&self) -> Option<u64> {
        self.source["created"].as_u64()
    }

    pub(crate) fn sent_at(&mut self, sent: Option<u64>) {
        if self.created().is_none()
            && let Some(sent) = sent
        {
            self.source["created"] = sent.into();
        }
    }

    pub(crate) fn asker(&self, name: impl Fn(&str) -> String) -> (Option<String>, String) {
        let titled = field(&self.source, "sessionTitle").is_some();
        match self.identity.child_session() {
            Some(child) => (
                Some(child.to_owned()),
                field(&self.source, "sessionTitle")
                    .map_or_else(|| name(child), |title| format!("{title} · {child}")),
            ),
            None => match self.identity.owner_session() {
                Some(owner) if titled => (Some(owner.to_owned()), self.session.clone()),
                Some(owner) => (Some(owner.to_owned()), name(owner)),
                None => (None, "Location".into()),
            },
        }
    }

    pub(crate) fn list_preview(&self) -> Option<String> {
        let raw = ["Command", "Resources", "Question", "Reason"]
            .into_iter()
            .find_map(|wanted| {
                self.detail
                    .iter()
                    .find(|(label, _)| *label == wanted)
                    .map(|(_, value)| value.as_str())
            })
            .or_else(|| {
                let content = if self.is_review() {
                    &self.source["payload"]
                } else {
                    &self.source
                };
                list(&content["fields"])
                    .first()
                    .and_then(|first| field(first, "title").or_else(|| field(first, "key")))
                    .or_else(|| {
                        list(&content["questions"])
                            .first()
                            .and_then(|q| field(q, "header").or_else(|| field(q, "question")))
                    })
                    .or_else(|| field(content, "action"))
            })?;
        let compact = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        (!compact.is_empty() && compact != self.title).then_some(compact)
    }

    pub(crate) fn review_preview(&self) -> (&str, &str) {
        let payload = &self.source["payload"];
        let owner = field(&self.source, "sessionTitle").unwrap_or(&self.identity.owner);
        let summary = field(payload, "action")
            .or_else(|| field(payload, "text"))
            .or_else(|| {
                list(&payload["fields"]).first().and_then(|first| {
                    field(first, "description")
                        .or_else(|| field(first, "title"))
                        .or_else(|| field(first, "key"))
                })
            })
            .or_else(|| {
                list(&payload["questions"])
                    .first()
                    .and_then(|question| field(question, "question"))
            })
            .or_else(|| field(payload, "reason"))
            .or_else(|| {
                list(&payload["tools"])
                    .first()
                    .and_then(|tool| field(tool, "name"))
            })
            .or_else(|| field(payload, "title"))
            .or_else(|| field(&self.source, "reason"))
            .unwrap_or_default();
        (owner, summary)
    }

    pub(crate) fn blocks_prompt(&self) -> bool {
        self.location.is_none()
            && matches!(
                self.identity.kind,
                Kind::Guardrail | Kind::Permission | Kind::Form
            )
    }

    pub(crate) fn delete_review(&self) -> io::Result<Call> {
        if self.identity.kind != Kind::Review {
            return Err(io::Error::other("not a review item"));
        }
        let action = match field(&self.source, "kind") {
            Some("permission" | "guardrail") => "Deny",
            Some("question" | "subagent_question") => "Dismiss",
            Some("recovery") => "Stop",
            _ => return Err(io::Error::other("review cannot be deleted")),
        };
        let selected = self
            .actions
            .iter()
            .position(|item| *item == action)
            .ok_or_else(|| io::Error::other("review action is unavailable"))?;
        self.control(selected, "")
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

    pub(crate) fn parse(kind: Kind, owner: &str, item: &Value) -> Option<Self> {
        let session = field(item, "sessionID")?;
        let owner = match kind {
            Kind::ChildQuestion if field(item, "parentID") == Some(owner) => owner,
            Kind::Guardrail | Kind::Permission | Kind::Review
                if field(item, "rootSessionID") == Some(owner) =>
            {
                session
            }
            _ if kind != Kind::ChildQuestion && session == owner => session,
            _ => return None,
        };
        let id = match kind {
            Kind::Review => field(item, "itemID")?,
            Kind::ChildQuestion
                if item["question"]["deferred"].as_bool() != Some(true)
                    && item["stoppedRecovery"].is_null()
                    && !field(&item["question"], "text")
                        .is_some_and(is_restart_recovery_question_text) =>
            {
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
        let (title, actions) = match (kind, category) {
            (Kind::Guardrail, _) | (Kind::Review, "guardrail") => {
                describe_operation(content, &mut detail);
                let mut actions = vec!["Deny", "Allow once", "Allow for this Session"];
                if kind == Kind::Guardrail {
                    actions.extend(["Show again", "Cancel request"]);
                }
                ("Guardrail review".into(), actions)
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
                ("Permission request".into(), actions)
            }
            (Kind::Form, _) | (Kind::Review, "form") => (
                field(content, "title").unwrap_or("Form").into(),
                vec![
                    "Reply",
                    if kind == Kind::Form {
                        "Cancel request"
                    } else {
                        "Dismiss"
                    },
                ],
            ),
            (Kind::Question, _) | (Kind::Review, "question") => (
                "Question".into(),
                vec![
                    "Reply",
                    if kind == Kind::Question {
                        "Reject question"
                    } else {
                        "Dismiss"
                    },
                ],
            ),
            (Kind::ChildQuestion, _) | (Kind::Review, "subagent_question") => {
                let question = if kind == Kind::ChildQuestion {
                    &item["question"]
                } else {
                    if field(item, "reason") == Some("restart") {
                        return None;
                    }
                    content
                };
                let text = field(question, "text")?;
                if is_restart_recovery_question_text(text) {
                    return None;
                }
                detail.push(("Question", text.into()));
                (
                    "Subagent question".into(),
                    if kind == Kind::ChildQuestion {
                        vec!["Reply"]
                    } else {
                        vec!["Reply", "Dismiss"]
                    },
                )
            }
            (Kind::Review, "recovery") => {
                detail.push((
                    "Recovery",
                    "The backend could not confirm whether interrupted work completed. Continue resumes the child Session. Stop leaves it stopped.".into(),
                ));
                for tool in list(&content["tools"]) {
                    if let Some(name) = field(tool, "name") {
                        detail.push(("Interrupted tools", name.into()));
                    }
                }
                ("Restart recovery".into(), vec!["Continue", "Stop"])
            }
            _ => return None,
        };
        if matches!(
            (kind, category),
            (Kind::Guardrail | Kind::Permission, _) | (Kind::Review, "guardrail" | "permission")
        ) && let Some(held) = held_reason(&content["escalation"])
            .or_else(|| (kind == Kind::Review).then(|| held_reason(item)).flatten())
        {
            detail.push(("Escalation", held));
        }
        if kind == Kind::Review {
            append_escalation(item, &mut detail);
        }
        append_escalation(content, &mut detail);
        let session = match field(item, "sessionTitle") {
            Some(title) => format!("{title} · {}", identity.owner),
            None => identity.owner.clone(),
        };
        Some(Self {
            identity,
            title,
            detail,
            session,
            actions,
            plain_answer: kind == Kind::ChildQuestion || category == "subagent_question",
            location: None,
            source: item.clone(),
        })
    }
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn held_reason(source: &Value) -> Option<String> {
    let cause = match field(source, "reason")? {
        "unavailable" => "The decision model or its signed-in route is unavailable",
        "invalid-request" => "The decision request was invalid",
        "provider-failed" => "The decision model's provider request failed",
        "timeout" => "The decision model timed out",
        "input-too-large" => "The request is too large for the decision model",
        "invalid-output" => "The decision model's answer failed validation",
        "refused" => "The decision model refused to judge this request",
        "truncated-output" => "The decision model's answer was cut off",
        "unsupported-output" => {
            "The decision model's route does not support strict structured decisions; choose a decision model on a supported route"
        }
        "escalated" => "The decision model passed this request to you",
        "low_confidence" => "The decision model was not confident enough to approve",
        "conflicting_grades" => "The decision model both favoured and opposed approval",
        _ => return None,
    };
    Some(format!("{cause}. Nothing was approved automatically."))
}

fn append_escalation(source: &Value, detail: &mut Vec<(&'static str, String)>) {
    let mut seen = BTreeSet::new();
    for entry in list(&source["coordinationEscalation"]["reasons"]) {
        let Some(reason) = field(entry, "reason") else {
            continue;
        };
        let formatted = match field(entry, "sessionID") {
            Some(session) => format!("{session} · {reason}"),
            None => reason.to_owned(),
        };
        if seen.insert(formatted.clone())
            && !detail
                .iter()
                .any(|(label, value)| *label == "Project escalation" && value == &formatted)
        {
            detail.push(("Project escalation", formatted));
        }
    }
}

fn describe_operation(content: &Value, detail: &mut Vec<(&'static str, String)>) {
    if let Some(reason) = field(content, "reason") {
        detail.push(("Reason", reason.into()));
    }
    let action = field(content, "action");
    if let Some(action) = action {
        detail.push(("Operation", action.into()));
    }
    let resource_label = if action == Some("shell") {
        "Command"
    } else {
        "Resources"
    };
    for (key, label) in [
        ("resources", resource_label),
        ("directories", "Scope"),
        ("ruleIDs", "Rules"),
        ("save", "Always"),
    ] {
        let mut seen = BTreeSet::new();
        for value in list(&content[key]).iter().filter_map(Value::as_str) {
            if seen.insert(value) {
                detail.push((label, value.to_owned()));
            }
        }
    }
    if let Some(label) = field(&content["risk"], "label") {
        let summary = match content["risk"]["level"].as_u64() {
            Some(level) => format!("{label} (level {level})"),
            None => label.to_owned(),
        };
        detail.push(("Risk", summary));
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
            Some("external") => value == &json!(true),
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

pub(crate) fn location_form_changed(event: &Value, location: &Location) -> bool {
    let place = &event["location"];
    if field(place, "directory") != Some(location.directory.as_str())
        || field(place, "workspaceID") != location.workspace_id.as_deref()
    {
        return false;
    }
    let data = &event["data"];
    match event["type"].as_str() {
        Some("form.created") => data["form"]["sessionID"] == "global",
        Some(
            "form.assessed" | "form.replied" | "form.cancelled" | "form.timed_out"
            | "form.deferred",
        ) => data["sessionID"] == "global",
        _ => false,
    }
}

pub(crate) async fn read_location(client: &Client, location: &Location) -> io::Result<Value> {
    let result = compio::time::timeout(
        wire::READ_TIMEOUT,
        client.call(
            "session.form.list",
            Scope::GlobalForm(location.clone()),
            wire::encode(json!({"params":{"sessionID":"global"}})),
        ),
    )
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "The Forms read timed out."))?
    .map_err(location_forms_error)?;
    wire::decode(result)
}

fn location_forms_error(error: ClientError) -> io::Error {
    use ClientError::*;
    use io::ErrorKind::{ConnectionAborted, InvalidData, Other, PermissionDenied, Unsupported};

    let (kind, message) = match error {
        UnknownOperation(_)
        | WrongMethod { .. }
        | RequestRejected(
            ProtocolError::Incompatible
            | ProtocolError::Revision(_)
            | ProtocolError::UnsupportedVariant,
        )
        | Protocol(
            ProtocolError::Incompatible
            | ProtocolError::Revision(_)
            | ProtocolError::UnsupportedVariant,
        ) => (
            Unsupported,
            "This TUI and runtime may be incompatible. Verify that both come from the same build.",
        ),
        Authentication | IdentityMismatch => (
            PermissionDenied,
            "The selected runtime could not be authenticated. Verify the runtime connection.",
        ),
        Server { ref type_name, .. } if type_name == "ycoding.v5.UnauthorizedError" => (
            PermissionDenied,
            "The runtime denied access to Location Forms. Verify the runtime connection.",
        ),
        Server { ref type_name, .. } if type_name == "ycoding.v5.InvalidRequestError" => (
            InvalidData,
            "The runtime rejected the Location Forms request. Verify the selected Location and workspace.",
        ),
        Server { ref type_name, .. } if type_name == "ycoding.v5.ServiceUnavailableError" => (
            Other,
            "The runtime is not ready to read Location Forms. Wait for startup, then press Ctrl+R.",
        ),
        Domain(_) => (
            InvalidData,
            "The Location Forms request or response could not be decoded. Verify that the TUI and runtime come from the same build.",
        ),
        Transport(_)
        | Unsent
        | Unknown
        | StreamInterrupted
        | RequestRejected(ProtocolError::Closed | ProtocolError::Epoch)
        | Protocol(ProtocolError::Closed | ProtocolError::Epoch) => (
            ConnectionAborted,
            "The Location Forms read did not complete. Check the runtime connection, then press Ctrl+R.",
        ),
        Protocol(_) | RequestRejected(_) => (
            InvalidData,
            "The native protocol rejected the Location Forms read. Verify that the TUI and runtime come from the same build.",
        ),
        Server { .. } => (
            Other,
            "The runtime rejected the Location Forms read. Check the runtime and press Ctrl+R.",
        ),
        _ => (
            Other,
            "The Location Forms read failed. Check the runtime and press Ctrl+R.",
        ),
    };
    io::Error::new(kind, message)
}

pub(crate) fn location_forms(location: &Location, result: &Value) -> io::Result<Vec<Pending>> {
    let items = result["data"]
        .as_array()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Invalid Location Form list."))?;
    let mut seen = BTreeSet::new();
    let mut forms = Vec::new();
    for item in items {
        let mut form = Pending::parse(Kind::Form, "global", item).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "Invalid Location Form in list.")
        })?;
        if seen.insert(form.identity.clone()) {
            form.location = Some(location.clone());
            forms.push(form);
        }
    }
    Ok(forms)
}

pub(crate) fn list_request(kind: Kind, id: &str) -> Value {
    let mut request = json!({"params":{"sessionID":id}});
    if kind == Kind::Permission {
        request["query"] = json!({"family":true});
    }
    request
}

pub(crate) async fn read(client: &Client, id: &str, kind: Kind) -> io::Result<Vec<Pending>> {
    let operation = match kind {
        Kind::Guardrail => Some("session.guardrail.request.list"),
        Kind::Permission => Some("session.permission.list"),
        Kind::Form => Some("session.form.list"),
        Kind::Question => Some("session.question.list"),
        Kind::Review => Some("session.review.list"),
        Kind::ChildQuestion => None,
    };
    let items = if let Some(operation) = operation {
        let scope = if kind == Kind::Form {
            Scope::Form(id.to_owned())
        } else {
            Scope::Session(id.to_owned())
        };
        wire::read(client, operation, scope, list_request(kind, id)).await?["data"].take()
    } else {
        children(client, id).await?
    };
    let items = items
        .as_array()
        .ok_or_else(|| io::Error::other("pending decisions are not representable"))?;
    let mut seen = BTreeSet::new();
    Ok(items
        .iter()
        .filter_map(|item| Pending::parse(kind, id, item))
        .filter(|item| seen.insert(item.identity.clone()))
        .collect())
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
        if page["summary"]["waiting"].as_u64() == Some(0) {
            break;
        }
        cursor = field(&page["cursor"], "next").map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    Ok(Value::Array(tasks))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_review_kept_for_a_person_says_why_in_plain_words() {
        let held = |kind: super::Kind, item: serde_json::Value| {
            super::Pending::parse(kind, "ses_root", &item)
                .unwrap()
                .detail
                .into_iter()
                .filter(|(label, _)| *label == "Escalation")
                .map(|(_, value)| value)
                .collect::<Vec<_>>()
        };
        let request = serde_json::json!({"id":"grq_1", "sessionID":"ses_root", "rootSessionID":"ses_root",
            "action":"shell", "resources":["git push"], "ruleIDs":["push"], "reason":"Pushes code",
            "escalation":{"reason":"unsupported-output"}});
        for kind in [super::Kind::Guardrail, super::Kind::Permission] {
            let shown = held(kind, request.clone());
            assert_eq!(shown.len(), 1, "{kind:?}");
            assert!(
                shown[0].contains("does not support strict structured decisions"),
                "{shown:?}"
            );
            assert!(
                shown[0].contains("Nothing was approved automatically"),
                "{shown:?}"
            );
        }
        let deferred = serde_json::json!({"itemID":"rvw_1", "sessionID":"ses_root", "rootSessionID":"ses_root",
            "kind":"guardrail", "reason":"low_confidence",
            "payload":{"type":"guardrail", "action":"shell", "resources":["git push"]}});
        assert!(held(super::Kind::Review, deferred)[0].contains("not confident enough"));
        let mut manual = request;
        manual.as_object_mut().unwrap().remove("escalation");
        assert!(held(super::Kind::Guardrail, manual).is_empty());
    }

    use super::*;

    #[compio::test]
    async fn a_child_question_scan_stops_at_zero_waiting_but_follows_a_pinned_page() {
        for waiting in [0, 1] {
            let (client, mut peer) = crate::testing::peer().await;
            let first = json!({"data":{"data":[], "cursor":{"next":"later"},"summary":{"total":40,"active":1,"running":1-waiting,"waiting":waiting}}});
            let next = json!({"data":{"data":[{"sessionID":"ses_hidden", "parentID":"ses_root", "agent":"build", "description":"Confirm", "model":{"providerID":"test","id":"one"}, "background":true, "state":"waiting", "revision":2,"time":{"created":1,"updated":2}, "question":{"id":"qst_choice","text":"Which file?","time":2}}], "cursor":{},"summary":{"total":40,"active":1,"running":0,"waiting":1}}});
            let (result, ()) =
                futures_util::join!(read(&client, "ses_root", Kind::ChildQuestion), async {
                    let (name, query) = peer.answer(first).await;
                    assert_eq!(name, "session.subagent.list");
                    assert_eq!(query["query"], json!({"limit":10}));
                    if waiting == 1 {
                        let (name, query) = peer.answer(next).await;
                        assert_eq!(name, "session.subagent.list");
                        assert_eq!(query["query"], json!({"limit":10,"cursor":"later"}));
                    }
                });
            let rows = result.unwrap();
            assert_eq!(rows.len(), waiting);
            if waiting == 1 {
                assert_eq!(rows[0].identity.id(), "qst_choice");
            }
            client.shutdown().await.unwrap();
        }
    }

    #[test]
    fn deleting_reviews_uses_exact_non_authorizing_decisions() {
        for (kind, payload, expected) in [
            (
                "permission",
                json!({"type":"permission"}),
                json!({"kind":"permission","reply":"reject"}),
            ),
            (
                "guardrail",
                json!({"type":"guardrail"}),
                json!({"kind":"guardrail","reply":"reject"}),
            ),
            (
                "question",
                json!({"type":"question"}),
                json!({"kind":"question","dismissed":true}),
            ),
            (
                "question",
                json!({"type":"form"}),
                json!({"kind":"question","dismissed":true}),
            ),
            (
                "subagent_question",
                json!({"type":"subagent_question","text":"Question"}),
                json!({"kind":"subagent_question","dismissed":true}),
            ),
            (
                "recovery",
                json!({"type":"recovery"}),
                json!({"kind":"recovery","choice":"stop"}),
            ),
        ] {
            let item = Pending::parse(
                Kind::Review,
                "ses_owner",
                &json!({
                    "itemID":"rev_exact", "sessionID":"ses_owner", "kind":kind, "payload":payload
                }),
            )
            .unwrap();
            let call = item.delete_review().unwrap();
            assert_eq!(call.operation, "session.review.decide");
            assert_eq!(
                call.request,
                json!({"params":{"sessionID":"ses_owner","itemID":"rev_exact"},"payload":{"decision":expected}})
            );
        }
    }

    #[test]
    fn guardrail_cancel_cannot_interrupt_or_approve() {
        let item = Pending::parse(Kind::Guardrail,"ses_root", &json!({"id":"grq_exact","sessionID":"ses_child","rootSessionID":"ses_root","action":"shell","hardReview":true})).unwrap();
        assert_eq!(
            item.actions,
            [
                "Deny",
                "Allow once",
                "Allow for this Session",
                "Show again",
                "Cancel request"
            ]
        );
        assert_eq!(item.kind_label(), "Guardrail");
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
    fn only_form_events_for_the_selected_directory_and_workspace_invalidate_location_forms() {
        let location = Location {
            directory: "/work".into(),
            workspace_id: Some("wrk_current".into()),
        };
        for kind in [
            "form.created",
            "form.assessed",
            "form.replied",
            "form.cancelled",
            "form.timed_out",
            "form.deferred",
        ] {
            for (session, same_owner) in [("global", true), ("ses_background", false)] {
                let data = if kind == "form.created" {
                    json!({"form":{"id":"frm_test","sessionID":session}})
                } else {
                    json!({"id":"frm_test","sessionID":session})
                };
                for (place, matching) in [
                    (
                        json!({"directory":"/work","workspaceID":"wrk_current"}),
                        true,
                    ),
                    (
                        json!({"directory":"/other","workspaceID":"wrk_current"}),
                        false,
                    ),
                    (
                        json!({"directory":"/work","workspaceID":"wrk_other"}),
                        false,
                    ),
                    (json!({"directory":"/work"}), false),
                    (Value::Null, false),
                ] {
                    assert_eq!(
                        super::location_form_changed(
                            &json!({"type":kind,"data":data,"location":place}),
                            &location
                        ),
                        same_owner && matching,
                    );
                }
            }
        }
        assert!(!super::location_form_changed(
            &json!({"type":"session.text.delta","data":{"sessionID":"global"},"location":{"directory":"/work","workspaceID":"wrk_current"}}),
            &location,
        ));
    }

    #[test]
    fn location_forms_errors_classify_allowlisted_server_types_without_exposing_payloads() {
        let hidden = "private backend fixture detail";
        for (type_name, kind, hint) in [
            (
                "ycoding.v5.UnauthorizedError",
                io::ErrorKind::PermissionDenied,
                "denied access",
            ),
            (
                "ycoding.v5.InvalidRequestError",
                io::ErrorKind::InvalidData,
                "selected Location and workspace",
            ),
            (
                "ycoding.v5.ServiceUnavailableError",
                io::ErrorKind::Other,
                "Wait for startup",
            ),
            (
                hidden,
                io::ErrorKind::Other,
                "rejected the Location Forms read",
            ),
        ] {
            let error = location_forms_error(ClientError::Server {
                type_name: type_name.into(),
                payload: wire::encode(json!({"message":hidden,"detail":{"value":hidden}})),
            });
            assert_eq!(error.kind(), kind);
            assert!(error.to_string().contains(hint));
            assert!(!error.to_string().contains(hidden));
            assert!(!error.to_string().contains(type_name));
        }
    }

    #[test]
    fn location_forms_errors_separate_compatibility_decoding_and_connection_failures() {
        let hidden = "private client fixture detail";
        for (error, kind, hint) in [
            (
                ClientError::UnknownOperation(hidden.into()),
                io::ErrorKind::Unsupported,
                "same build",
            ),
            (
                ClientError::RequestRejected(ProtocolError::Revision(7)),
                io::ErrorKind::Unsupported,
                "same build",
            ),
            (
                ClientError::Domain(hidden),
                io::ErrorKind::InvalidData,
                "could not be decoded",
            ),
            (
                ClientError::Transport(hidden),
                io::ErrorKind::ConnectionAborted,
                "runtime connection",
            ),
        ] {
            let error = location_forms_error(error);
            assert_eq!(error.kind(), kind);
            assert!(error.to_string().contains(hint));
            assert!(!error.to_string().contains(hidden));
        }
    }

    #[test]
    fn location_forms_reject_session_items_and_settle_only_in_the_selected_workspace() {
        let location = Location {
            directory: "/work".into(),
            workspace_id: Some("wrk_a".into()),
        };
        let mut result = json!({"data":[
            {"id":"frm_a","sessionID":"global","title":"Choose","fields":[{"key":"ready","type":"boolean"}]}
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
        result["data"][0]["sessionID"] = json!("ses_other");
        assert!(location_forms(&location, &result).is_err());
    }

    #[test]
    fn a_descendant_permission_docks_under_its_root_and_replies_to_the_child() {
        let item = json!({"id":"per_child","sessionID":"ses_child","rootSessionID":"ses_root","action":"shell","resources":["ls"]});
        let pending = Pending::parse(Kind::Permission, "ses_root", &item).unwrap();
        assert_eq!(
            pending.control(1, "").unwrap().request["params"],
            json!({"sessionID":"ses_child","requestID":"per_child"})
        );
        assert!(Pending::parse(Kind::Permission, "ses_other", &item).is_none());
        assert_eq!(
            list_request(Kind::Permission, "ses_root"),
            json!({"params":{"sessionID":"ses_root"},"query":{"family":true}})
        );
        assert_eq!(
            list_request(Kind::Question, "ses_root"),
            json!({"params":{"sessionID":"ses_root"}})
        );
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
