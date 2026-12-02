use super::Error;
use serde::Deserialize;
use std::collections::BTreeSet;
use ycoding_ai::llm::Usage;

#[derive(Debug, PartialEq)]
pub(crate) enum Update {
    Init(String),
    Text(String),
}

pub(crate) struct Reply {
    pub conversation: String,
    pub final_text: Option<String>,
    pub usage: Option<Usage>,
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Frame {
    Init {
        conversation_id: Option<String>,
        init: Init,
    },
    StepUpdate {
        step_update: Step,
    },
    Result {
        result: ResultFrame,
    },
}

#[derive(Deserialize)]
struct Init {
    cwd: String,
    tools: Vec<String>,
    permission_mode: String,
}

#[derive(Deserialize)]
struct Step {
    conversation_id: String,
    step_index: u64,
    state: String,
    step_type: String,
    text_delta: Option<String>,
}

#[derive(Deserialize)]
struct ResultFrame {
    conversation_id: String,
    status: String,
    response: Option<String>,
    error: Option<serde_json::Value>,
    usage: Option<Tokens>,
}

#[derive(Deserialize)]
struct Tokens {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    thinking_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    total_tokens: Option<u64>,
}

pub(crate) struct Stream {
    initialized: bool,
    init_conversation: Option<String>,
    conversation: Option<String>,
    done: BTreeSet<u64>,
    streamed: bool,
    result: Option<Reply>,
    failed: bool,
}

impl Stream {
    pub(crate) fn new() -> Self {
        Self {
            initialized: false,
            init_conversation: None,
            conversation: None,
            done: BTreeSet::new(),
            streamed: false,
            result: None,
            failed: false,
        }
    }

    pub(crate) fn push(&mut self, line: &[u8]) -> Result<Vec<Update>, Error> {
        let result = self.parse(line);
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    fn parse(&mut self, line: &[u8]) -> Result<Vec<Update>, Error> {
        if self.failed || self.result.is_some() {
            return Err(Error::InvalidResponse);
        }
        let frame: Frame = serde_json::from_slice(line).map_err(|_| Error::InvalidResponse)?;
        match frame {
            Frame::Init {
                conversation_id,
                init,
            } => {
                if self.initialized || init.cwd.is_empty() || init.permission_mode != "strict" {
                    return Err(Error::InvalidResponse);
                }
                let _ = init.tools;
                if let Some(id) = &conversation_id {
                    if !valid_id(id) {
                        return Err(Error::InvalidResponse);
                    }
                }
                self.initialized = true;
                self.init_conversation = conversation_id;
                Ok(vec![])
            }
            Frame::StepUpdate { step_update: step } => {
                if !self.initialized
                    || !matches!(step.state.as_str(), "ACTIVE" | "DONE")
                    || step.step_type.is_empty()
                    || self.done.contains(&step.step_index)
                {
                    return Err(Error::InvalidResponse);
                }
                let mut updates = self.identify(&step.conversation_id)?;
                if step.state == "DONE" {
                    self.done.insert(step.step_index);
                }
                if step.step_type == "agent_response"
                    && let Some(text) = step.text_delta
                    && !text.is_empty()
                {
                    self.streamed = true;
                    updates.push(Update::Text(text));
                }
                Ok(updates)
            }
            Frame::Result { result } => {
                if !self.initialized {
                    return Err(Error::InvalidResponse);
                }
                let updates = self.identify(&result.conversation_id)?;
                if result.status != "SUCCESS" || result.error.is_some() {
                    return Err(Error::Unsuccessful);
                }
                let text = result
                    .response
                    .filter(|text| !text.trim().is_empty())
                    .ok_or(Error::InvalidResponse)?;
                self.result = Some(Reply {
                    conversation: result.conversation_id,
                    final_text: (!self.streamed).then_some(text),
                    usage: result.usage.map(|tokens| Usage {
                        input_tokens: tokens.input_tokens.map(|v| v as f64),
                        output_tokens: tokens.output_tokens.map(|v| v as f64),
                        reasoning_tokens: tokens.thinking_tokens.map(|v| v as f64),
                        cache_read_input_tokens: tokens.cache_read_tokens.map(|v| v as f64),
                        total_tokens: tokens.total_tokens.map(|v| v as f64),
                        ..Default::default()
                    }),
                });
                Ok(updates)
            }
        }
    }

    fn identify(&mut self, id: &str) -> Result<Vec<Update>, Error> {
        if !valid_id(id)
            || self
                .init_conversation
                .as_deref()
                .is_some_and(|old| old != id)
            || self.conversation.as_deref().is_some_and(|old| old != id)
        {
            return Err(Error::InvalidResponse);
        }
        if self.conversation.is_none() {
            self.conversation = Some(id.to_owned());
            return Ok(vec![Update::Init(id.to_owned())]);
        }
        Ok(vec![])
    }

    pub(crate) fn finish(self) -> Result<Reply, Error> {
        if self.failed {
            return Err(Error::InvalidResponse);
        }
        self.result.ok_or(Error::InvalidResponse)
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    const INIT: &[u8] =
        br#"{"event":"init","init":{"cwd":"/work","tools":[],"permission_mode":"strict"}}"#;
    const ACTIVE: &[u8] = br#"{"event":"step_update","step_update":{"conversation_id":"c1","step_index":2,"state":"ACTIVE","step_type":"agent_response","text_delta":"hello"}}"#;
    const DONE: &[u8] = br#"{"event":"step_update","step_update":{"conversation_id":"c1","step_index":2,"state":"DONE","step_type":"agent_response","text_delta":" world"}}"#;
    const RESULT: &[u8] = br#"{"event":"result","result":{"conversation_id":"c1","status":"SUCCESS","response":"hello world","usage":{"input_tokens":10,"output_tokens":5,"thinking_tokens":3,"cache_read_tokens":2,"total_tokens":15}}}"#;

    #[test]
    fn streaming_text_and_terminal_usage() {
        let mut stream = Stream::new();
        assert!(stream.push(INIT).unwrap().is_empty());
        assert_eq!(
            stream.push(ACTIVE).unwrap(),
            vec![Update::Init("c1".into()), Update::Text("hello".into())]
        );
        assert_eq!(
            stream.push(DONE).unwrap(),
            vec![Update::Text(" world".into())]
        );
        assert!(stream.push(RESULT).unwrap().is_empty());
        let reply = stream.finish().unwrap();
        assert_eq!(reply.conversation, "c1");
        assert_eq!(reply.final_text, None);
        let usage = reply.usage.unwrap();
        assert_eq!(usage.input_tokens, Some(10.0));
        assert_eq!(usage.output_tokens, Some(5.0));
        assert_eq!(usage.reasoning_tokens, Some(3.0));
        assert_eq!(usage.cache_read_input_tokens, Some(2.0));
        assert_eq!(usage.total_tokens, Some(15.0));
    }

    #[test]
    fn short_done_and_nonstreamed_fallback() {
        let mut stream = Stream::new();
        stream.push(INIT).unwrap();
        assert_eq!(stream.push(br#"{"event":"step_update","step_update":{"conversation_id":"c1","step_index":1,"state":"DONE","step_type":"tool","tool_info":{"name":"run_command","output":"not a response"}}}"#).unwrap(), vec![Update::Init("c1".into())]);
        assert_eq!(stream.push(br#"{"event":"step_update","step_update":{"conversation_id":"c1","step_index":2,"state":"DONE","step_type":"agent_response","text_delta":"hello world"}}"#).unwrap(), vec![Update::Text("hello world".into())]);
        stream.push(RESULT).unwrap();
        assert_eq!(stream.finish().unwrap().final_text, None);
        let mut stream = Stream::new();
        stream.push(INIT).unwrap();
        assert_eq!(
            stream.push(RESULT).unwrap(),
            vec![Update::Init("c1".into())]
        );
        assert_eq!(
            stream.finish().unwrap().final_text.as_deref(),
            Some("hello world")
        );
    }

    #[test]
    fn rejects_invalid_order_truncation_and_duplicate_frames() {
        assert!(Stream::new().push(ACTIVE).is_err());
        let mut stream = Stream::new();
        stream.push(INIT).unwrap();
        assert!(stream.push(INIT).is_err());
        let mut stream = Stream::new();
        stream.push(INIT).unwrap();
        stream.push(DONE).unwrap();
        assert!(stream.push(DONE).is_err());
        let mut stream = Stream::new();
        stream.push(INIT).unwrap();
        stream.push(RESULT).unwrap();
        assert!(stream.push(RESULT).is_err());
        assert!(stream.finish().is_err());
        let mut stream = Stream::new();
        stream.push(INIT).unwrap();
        assert!(stream.finish().is_err());
        assert!(Stream::new().push(b"{\"event\":").is_err());
    }

    #[test]
    fn rejects_errors_malformed_and_mismatched_identity() {
        for frame in [
            br#"{"event":"result","result":{"conversation_id":"c1","status":"ERROR","response":"","error":"failed"}}"#.as_slice(),
            br#"{"event":"result","result":{"conversation_id":"c2","status":"SUCCESS","response":"wrong"}}"#,
            br#"{"event":"step_update","step_update":{"conversation_id":"c1","step_index":2,"state":"DONE","step_type":"agent_response","text_delta":7}}"#,
            br#"{"event":"result","result":{"conversation_id":"c1","status":"SUCCESS","response":"ok","usage":{"thinking_tokens":-1}}}"#,
        ] {
            let mut stream = Stream::new();
            stream.push(INIT).unwrap();
            stream.push(ACTIVE).unwrap();
            assert!(stream.push(frame).is_err());
        }
    }

    #[test]
    fn requires_strict_init_and_preserves_partial_usage() {
        assert!(Stream::new().push(br#"{"event":"init","init":{"cwd":"/work","tools":[],"permission_mode":"request-review"}}"#).is_err());
        let mut stream = Stream::new();
        stream.push(INIT).unwrap();
        stream.push(br#"{"event":"result","result":{"conversation_id":"c1","status":"SUCCESS","response":"ok","usage":{"input_tokens":10,"thinking_tokens":3}}}"#).unwrap();
        let usage = stream.finish().unwrap().usage.unwrap();
        assert_eq!(usage.input_tokens, Some(10.0));
        assert_eq!(usage.reasoning_tokens, Some(3.0));
        assert_eq!(usage.cache_read_input_tokens, None);
    }
}
