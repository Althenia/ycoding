use crate::Fault;
use serde_json::{Value, json};
use std::{collections::HashSet, path::PathBuf};

pub enum Inbound {
    Send(Value),
    Call {
        id: Value,
        method: String,
        params: Value,
    },
    Answer {
        id: Value,
        result: Result<Value, Value>,
    },
    Cancel(Value),
    Ignore,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    New,
    Negotiated,
    Ready,
}

pub struct Peer {
    home: PathBuf,
    phase: Phase,
    opt_out: HashSet<String>,
}

pub fn error(id: &Value, fault: Fault) -> Value {
    json!({"id":id,"error":{"code":fault.code,"message":fault.message}})
}

impl Peer {
    pub fn new(home: PathBuf) -> Self {
        Self {
            home,
            phase: Phase::New,
            opt_out: HashSet::new(),
        }
    }

    pub fn receive(&mut self, mut frame: Value) -> Inbound {
        let invalid = || {
            Inbound::Send(error(
                &Value::Null,
                Fault {
                    code: -32600,
                    message: "Invalid Request".into(),
                },
            ))
        };
        let Some(object) = frame.as_object_mut() else {
            return invalid();
        };
        let id = object.remove("id");
        if id
            .as_ref()
            .is_some_and(|id| !id.is_string() && !id.is_i64())
        {
            return invalid();
        }
        let Some(method) = object.remove("method") else {
            let Some(id) = id else { return invalid() };
            if self.phase != Phase::Ready {
                return invalid();
            }
            return match (object.remove("result"), object.remove("error")) {
                (Some(result), None) => Inbound::Answer {
                    id,
                    result: Ok(result),
                },
                (None, Some(err)) if err["code"].is_i64() && err["message"].is_string() => {
                    Inbound::Answer {
                        id,
                        result: Err(err),
                    }
                }
                _ => invalid(),
            };
        };
        let Some(method) = method.as_str() else {
            return invalid();
        };
        if object.contains_key("result") || object.contains_key("error") {
            return invalid();
        }
        let Some(id) = id else {
            if method == "initialized" && self.phase == Phase::Negotiated {
                self.phase = Phase::Ready;
            }
            if method == "$/cancelRequest" && self.phase == Phase::Ready {
                let id = object
                    .get("params")
                    .and_then(|params| params.get("id"))
                    .unwrap_or(&Value::Null);
                if id.is_string() || id.is_i64() {
                    return Inbound::Cancel(id.clone());
                }
            }
            return Inbound::Ignore;
        };
        let params = object.remove("params").unwrap_or_else(|| json!({}));
        if method == "initialize" {
            if self.phase != Phase::New {
                return Inbound::Send(error(&id, Fault::invalid("Already initialized")));
            }
            if !params["clientInfo"]["name"].is_string()
                || !params["clientInfo"]["version"].is_string()
                || (!params["capabilities"].is_null() && !params["capabilities"].is_object())
            {
                return Inbound::Send(error(
                    &id,
                    Fault::invalid("Expected initialize clientInfo and capabilities"),
                ));
            }
            let opt_out = &params["capabilities"]["optOutNotificationMethods"];
            if !opt_out.is_null() {
                let Some(methods) = opt_out.as_array().and_then(|a| {
                    a.iter()
                        .map(|v| v.as_str().map(str::to_owned))
                        .collect::<Option<HashSet<_>>>()
                }) else {
                    return Inbound::Send(error(
                        &id,
                        Fault::invalid("Invalid optOutNotificationMethods"),
                    ));
                };
                self.opt_out = methods;
            }
            self.phase = Phase::Negotiated;
            return Inbound::Send(
                json!({"id":id,"result":{"userAgent":concat!("ycoding-native-executor/",env!("CARGO_PKG_VERSION")),"codexHome":self.home,"platformFamily":std::env::consts::FAMILY,"platformOs":std::env::consts::OS}}),
            );
        }
        if self.phase != Phase::Ready {
            return Inbound::Send(error(
                &id,
                Fault {
                    code: -32002,
                    message: "Not initialized".into(),
                },
            ));
        }
        if !params.is_object() && !params.is_null() {
            return Inbound::Send(error(&id, Fault::invalid("Expected named parameters")));
        }
        Inbound::Call {
            id,
            method: method.into(),
            params,
        }
    }

    pub fn publish(&self, frame: &Value) -> bool {
        self.phase == Phase::Ready
            && (frame.get("id").is_some()
                || !frame["method"]
                    .as_str()
                    .is_some_and(|m| self.opt_out.contains(m)))
    }
}
