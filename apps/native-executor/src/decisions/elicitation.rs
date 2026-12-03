use super::{
    native::{Call, Candidate, Delivery, Kind},
    text,
};
use crate::Fault;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
enum Input {
    Approval,
    Question,
    Form,
    Child,
    Recovery,
}

impl Candidate {
    fn content(&self) -> &Value {
        if self.kind == Kind::Review {
            &self.row["payload"]
        } else {
            &self.row
        }
    }

    fn input(&self) -> Result<Input, Fault> {
        match (
            self.kind,
            text(self.content(), "type"),
            text(&self.row, "kind"),
        ) {
            (Kind::Permission | Kind::Guardrail, _, _)
            | (Kind::Review, Some("permission"), Some("permission"))
            | (Kind::Review, Some("guardrail"), Some("guardrail")) => Ok(Input::Approval),
            (Kind::Question, _, _) | (Kind::Review, Some("question"), Some("question")) => {
                Ok(Input::Question)
            }
            (Kind::Form, _, _) | (Kind::Review, Some("form"), Some("question")) => Ok(Input::Form),
            (Kind::Child, _, _)
            | (Kind::Review, Some("subagent_question"), Some("subagent_question")) => {
                Ok(Input::Child)
            }
            (Kind::StoppedRecovery, _, _) | (Kind::Review, Some("recovery"), Some("recovery")) => {
                Ok(Input::Recovery)
            }
            _ => Err(Fault::internal(
                "Native review kind and payload do not match",
            )),
        }
    }

    pub fn check(&self) -> Result<(), Fault> {
        let content = self.content();
        let valid = match self.input()? {
            Input::Approval => {
                text(content, "action").is_some()
                    && content["resources"]
                        .as_array()
                        .is_some_and(|resources| resources.iter().all(Value::is_string))
            }
            Input::Question => content["questions"].as_array().is_some_and(|questions| {
                !questions.is_empty()
                    && questions.iter().all(|q| {
                        q["header"].is_string()
                            && text(q, "question").is_some()
                            && q["options"].as_array().is_some_and(|options| {
                                let mut labels = BTreeSet::new();
                                (q["custom"] != false || !options.is_empty())
                                    && options.iter().all(|option| {
                                        text(option, "label")
                                            .is_some_and(|label| labels.insert(label))
                                            && option["description"].is_string()
                                    })
                            })
                    })
            }),
            Input::Form => text(content, "title").is_some() && content["fields"].is_array(),
            Input::Child => text(content, "text").is_some(),
            Input::Recovery => self.kind == Kind::StoppedRecovery || content["tools"].is_array(),
        };
        if !valid {
            return Err(Fault::internal(
                "Native decision fields are not representable",
            ));
        }
        Ok(())
    }

    pub fn frame(&self, thread: &str, id: &str) -> Result<Value, Fault> {
        let mut properties = Map::new();
        let mut required = Vec::new();
        let content = self.content();
        let input = self.input()?;
        if let Some(Delivery::UserInput { turn, item }) = &self.delivery {
            let questions = match input {
                Input::Question => array(&content["questions"])
                    .iter()
                    .enumerate()
                    .map(|(index, question)| {
                        let options = &question["options"];
                        user_input_question(
                            &format!("q{}", index + 1),
                            &question["header"],
                            &question["question"],
                            question["custom"] != false,
                            (!array(options).is_empty()).then_some(options),
                        )
                    })
                    .collect(),
                Input::Child => vec![
                    user_input_question(
                        "text",
                        &json!("Child question"),
                        &content["text"],
                        true,
                        None,
                    ),
                    user_input_question(
                        "data",
                        &json!("Structured answer"),
                        &json!("Add JSON data if needed. Leave blank to omit."),
                        true,
                        None,
                    ),
                ],
                _ => return Err(Fault::internal("Decision cannot use a user input card")),
            };
            return Ok(
                json!({"id":id,"method":"item/tool/requestUserInput","params":{
                    "threadId":thread,"turnId":turn,"itemId":item,"questions":questions,
                    "isBlocking":true,"autoResolutionMs":null
                }}),
            );
        }
        let mut message = match input {
            Input::Approval => {
                properties.insert("choice".into(), enum_field("Decision", &["once", "reject"]));
                required.push("choice".to_owned());
                let name = if self.kind == Kind::Guardrail || self.row["kind"] == "guardrail" {
                    "guardrail"
                } else {
                    "permission"
                };
                let mut message = format!(
                    "YCoding {name}: {}\nWorkspace: {}\nRequested resources: {}",
                    content["action"].as_str().unwrap_or_default(),
                    self.directory(),
                    content["resources"]
                );
                if let Some(reason) = text(content, "reason") {
                    message.push_str(&format!("\n{reason}"));
                }
                message.push_str("\nApprove once or reject. No lasting grant is available here.");
                message
            }
            Input::Question => {
                for (index, question) in array(&content["questions"]).iter().enumerate() {
                    let key = format!("q{}", index + 1);
                    let question_text = question["question"].as_str().unwrap_or_default();
                    let title = question["header"]
                        .as_str()
                        .filter(|title| !title.is_empty())
                        .unwrap_or(question_text);
                    let closed = question["custom"] == false;
                    let multiple = question["multiple"] == true;
                    let options = array(&question["options"]);
                    let mut field = match (multiple, closed) {
                        (true, _) => {
                            json!({"type":"array","items":{"anyOf": options.iter().map(|option| json!({"const":option["label"],"title":option["label"]})).collect::<Vec<_>>()},"minItems":1})
                        }
                        (false, true) => {
                            json!({"type":"string","oneOf": options.iter().map(|option| json!({"const":option["label"],"title":option["label"]})).collect::<Vec<_>>()})
                        }
                        (false, false) => json!({"type":"string","minLength":1}),
                    };
                    field["title"] = json!(title);
                    if !closed {
                        let options = options
                            .iter()
                            .filter_map(|option| text(option, "label"))
                            .collect::<Vec<_>>();
                        field["description"] =
                            json!(format!("Suggested labels: {}", json!(options)));
                    }
                    properties.insert(key.clone(), field);
                    required.push(key);
                }
                let questions = array(&content["questions"])
                    .iter()
                    .enumerate()
                    .map(|(index, question)| {
                        format!(
                            "{}. {}\n{}",
                            index + 1,
                            question["question"].as_str().unwrap_or_default(),
                            array(&question["options"])
                                .iter()
                                .map(|option| format!(
                                    "{}: {}",
                                    option["label"].as_str().unwrap_or_default(),
                                    option["description"].as_str().unwrap_or_default()
                                ))
                                .collect::<Vec<_>>()
                                .join("\n")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                format!("YCoding Question\n{questions}")
            }
            Input::Form => {
                properties.insert("fields".into(), json!({"type":"string","title":"Form answers (JSON object)","description":"Use the native field keys and values. YCoding validates the submitted answers."}));
                required.push("fields".into());
                format!(
                    "YCoding Form: {}\nNative fields: {}",
                    content["title"].as_str().unwrap_or_default(),
                    content["fields"]
                )
            }
            Input::Child => {
                properties.insert(
                    "text".into(),
                    json!({"type":"string","title":"Answer text"}),
                );
                properties.insert(
                    "data".into(),
                    json!({"type":"string","title":"Optional structured answer (JSON)"}),
                );
                format!(
                    "YCoding child question\n{}",
                    content["text"].as_str().unwrap_or_default()
                )
            }
            Input::Recovery => {
                let stopped = self.kind == Kind::StoppedRecovery;
                let choices: &[_] = if stopped {
                    &["continue"]
                } else {
                    &["continue", "stop"]
                };
                properties.insert("choice".into(), enum_field("Recovery decision", choices));
                required.push("choice".into());
                if stopped {
                    "YCoding recovery: This child was stopped. Continue starts a new step from retained history.".into()
                } else {
                    let tools = array(&content["tools"])
                        .iter()
                        .filter_map(|tool| text(tool, "name"))
                        .collect::<Vec<_>>();
                    format!(
                        "YCoding recovery: Interrupted work may have completed. Continue starts a new step from retained history; Stop leaves the child stopped.\nInterrupted tools: {}",
                        json!(tools)
                    )
                }
            }
        };
        if matches!(self.kind, Kind::Review | Kind::StoppedRecovery) {
            message.push_str(&format!(
                "\nReview owner: {}",
                self.row
                    .get("sessionTitle")
                    .and_then(Value::as_str)
                    .unwrap_or(self.owner_id())
            ));
        }
        if self.can_decline()? {
            message.push_str("\nDecline rejects or dismisses the native request. Cancel closes this dialog without submitting a decision.");
        } else {
            message
                .push_str("\nDecline or cancel closes this dialog without submitting a decision.");
        }
        let mut frame = json!({"id":id,"method":"mcpServer/elicitation/request","params":{
            "threadId":thread,"serverName":"ycoding","mode":"form","message":message,
            "requestedSchema":{"type":"object","properties":properties,"required":required}
        }});
        if let Some(Delivery::Elicitation { turn: Some(turn) }) = &self.delivery {
            frame["params"]["turnId"] = json!(turn);
        }
        Ok(frame)
    }

    fn can_decline(&self) -> Result<bool, Fault> {
        Ok(match self.input()? {
            Input::Approval | Input::Question | Input::Form => true,
            Input::Child => self.kind == Kind::Review,
            Input::Recovery => false,
        })
    }

    pub fn decode(&self, session: &str, frame: &Value) -> Result<Option<Call>, Fault> {
        let invalid = || Fault::invalid("Response does not match the offered decision");
        let result = match (frame.get("result"), frame.get("error")) {
            (None, Some(error))
                if error["code"].as_i64().is_some() && error["message"].is_string() =>
            {
                return Ok(None);
            }
            (Some(result), None) => result,
            _ => return Err(invalid()),
        };
        let normalized;
        let (decline, content) = if matches!(self.delivery, Some(Delivery::UserInput { .. })) {
            normalized = user_input_answers(result).ok_or_else(invalid)?;
            if normalized.as_object().is_some_and(Map::is_empty) {
                return Ok(None);
            }
            (false, &normalized)
        } else {
            match result["action"].as_str() {
                Some("cancel") => return Ok(None),
                Some("decline") => (true, &Value::Null),
                Some("accept") => (false, &result["content"]),
                _ => return Err(invalid()),
            }
        };
        if decline && !self.can_decline()? {
            return Ok(None);
        }
        let input = self.input()?;
        let value = if decline {
            match input {
                Input::Approval => json!("reject"),
                _ => Value::Null,
            }
        } else {
            let fields = content.as_object().ok_or_else(invalid)?;
            match input {
                Input::Approval | Input::Recovery => {
                    let choice = text(content, "choice").ok_or_else(invalid)?;
                    let valid = match input {
                        Input::Approval => matches!(choice, "once" | "reject"),
                        _ => {
                            choice == "continue"
                                || (choice == "stop" && self.kind != Kind::StoppedRecovery)
                        }
                    };
                    if !valid || fields.len() != 1 {
                        return Err(invalid());
                    }
                    json!(choice)
                }
                Input::Question => question_answers(self.content(), fields).ok_or_else(invalid)?,
                Input::Form => {
                    let answer = json_field(content, "fields")
                        .filter(Value::is_object)
                        .ok_or_else(invalid)?;
                    if fields.len() != 1 {
                        return Err(invalid());
                    }
                    answer
                }
                Input::Child => {
                    if fields
                        .keys()
                        .any(|key| !matches!(key.as_str(), "text" | "data"))
                    {
                        return Err(invalid());
                    }
                    let mut answer = Map::new();
                    if let Some(value) = fields.get("text") {
                        let value = value
                            .as_str()
                            .filter(|text| text.encode_utf16().count() <= 8192)
                            .ok_or_else(invalid)?;
                        if !value.trim().is_empty() {
                            answer.insert("text".into(), json!(value));
                        }
                    }
                    if let Some(value) = fields.get("data") {
                        let value = value.as_str().ok_or_else(invalid)?;
                        if !value.trim().is_empty() {
                            answer.insert(
                                "data".into(),
                                json_field(content, "data").ok_or_else(invalid)?,
                            );
                        }
                    }
                    if answer.is_empty() {
                        return Err(invalid());
                    }
                    Value::Object(answer)
                }
            }
        };
        let (operation, payload) = match self.kind {
            Kind::Permission if value == "reject" => ("session.permission.reject", Some(json!({}))),
            Kind::Permission => ("session.permission.reply", Some(json!({"reply":value}))),
            Kind::Guardrail => (
                "session.guardrail.request.reply",
                Some(json!({"reply":value})),
            ),
            Kind::Question if decline => ("session.question.reject", None),
            Kind::Question => ("session.question.reply", Some(json!({"answers":value}))),
            Kind::Form if decline => ("session.form.cancel", None),
            Kind::Form => ("session.form.reply", Some(json!({"answer":value}))),
            Kind::Child => ("session.subagent.answer", Some(value)),
            Kind::Review | Kind::StoppedRecovery => {
                let kind = if self.kind == Kind::StoppedRecovery {
                    "recovery"
                } else {
                    text(&self.row, "kind").ok_or_else(invalid)?
                };
                let mut decision = match input {
                    Input::Approval => json!({"reply":value}),
                    Input::Recovery => json!({"choice":value}),
                    _ if decline => json!({"dismissed":true}),
                    Input::Question | Input::Form => json!({"answers":value}),
                    Input::Child => value,
                };
                decision["kind"] = json!(kind);
                ("session.review.decide", Some(json!({"decision":decision})))
            }
        };
        Ok(Some(self.call(session, operation, payload)))
    }
}

fn question_answers(content: &Value, fields: &Map<String, Value>) -> Option<Value> {
    let questions = array(&content["questions"]);
    if fields.len() != questions.len() {
        return None;
    }
    questions
        .iter()
        .enumerate()
        .map(|(index, question)| {
            let field = fields.get(&format!("q{}", index + 1))?;
            let multiple = question["multiple"] == true;
            let closed = question["custom"] == false;
            let answers = if multiple {
                field.as_array()?.clone()
            } else {
                vec![json!(field.as_str()?)]
            };
            let mut seen = BTreeSet::new();
            let options = array(&question["options"]);
            if answers.is_empty()
                || !answers.iter().all(|answer| {
                    answer.as_str().is_some_and(|label| {
                        !label.trim().is_empty()
                            && seen.insert(label)
                            && (!closed
                                || options
                                    .iter()
                                    .any(|option| text(option, "label") == Some(label)))
                    })
                })
            {
                return None;
            }
            Some(Value::Array(answers))
        })
        .collect::<Option<Vec<_>>>()
        .map(Value::Array)
}

fn user_input_question(
    id: &str,
    header: &Value,
    question: &Value,
    custom: bool,
    options: Option<&Value>,
) -> Value {
    json!({"id":id,"header":header,"question":question,"isOther":custom,"isSecret":false,"options":options})
}

fn user_input_answers(result: &Value) -> Option<Value> {
    if result.as_object()?.len() != 1 {
        return None;
    }
    result["answers"]
        .as_object()?
        .iter()
        .map(|(id, answer)| {
            let [value] = answer["answers"].as_array()?.as_slice() else {
                return None;
            };
            (answer.as_object()?.len() == 1
                && value.as_str().is_some_and(|text| !text.trim().is_empty()))
            .then(|| (id.clone(), value.clone()))
        })
        .collect::<Option<Map<_, _>>>()
        .map(Value::Object)
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn enum_field(title: &str, choices: &[&str]) -> Value {
    json!({"type":"string","title":title,"enum":choices})
}

fn json_field(content: &Value, key: &str) -> Option<Value> {
    serde_json::from_str(content.get(key)?.as_str()?).ok()
}
