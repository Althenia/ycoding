use ycoding_schema::{LosslessString, session_message};

const CALLS: &[(&str, &str)] = &[
    ("execute", "code"),
    ("shell", "command"),
    ("read", "path"),
    ("write", "path"),
    ("edit", "path"),
    ("patch", "patchText"),
    ("grep", "pattern"),
    ("glob", "pattern"),
];

pub(super) fn requested_example(history: &[session_message::Info]) -> bool {
    let Some(user) = history.iter().rev().find_map(|message| match message {
        session_message::Info::User(user) => Some(user),
        _ => None,
    }) else {
        return false;
    };
    let task = crate::session::shared_context::task_text(&user.text, user.metadata.as_ref());
    let Some(task) = task.as_str() else {
        return false;
    };
    let lower = task.to_ascii_lowercase();
    let mut literal = false;
    let mut tool = false;
    for word in lower.split(|c: char| !c.is_alphanumeric()) {
        literal |= matches!(
            word,
            "example"
                | "examples"
                | "literal"
                | "verbatim"
                | "sample"
                | "illustrate"
                | "transcript"
        );
        tool |= matches!(word, "tool" | "tools") || CALLS.iter().any(|(name, _)| word == *name);
    }
    literal && tool
}

#[derive(Default)]
pub(super) struct Filter {
    pub literal: bool,
    pub removed: bool,
    line: String,
    heading: String,
    ordinary: bool,
    fence: Option<&'static str>,
    result: bool,
}

impl Filter {
    pub fn push(&mut self, delta: LosslessString) -> LosslessString {
        if self.literal || delta.is_empty() {
            return delta;
        }
        let Some(text) = delta.as_str() else {
            return crate::instructions::join(&[self.finish(), delta], "");
        };
        if self.ordinary && !text.contains('\n') {
            return delta;
        }
        let mut output = String::new();
        for part in text.split_inclusive('\n') {
            let complete = part.ends_with('\n');
            if self.ordinary {
                output.push_str(part);
                self.ordinary = !complete;
                continue;
            }
            self.line.push_str(part);
            let start = self.line.trim_start();
            if complete {
                self.complete(&mut output);
            } else if !self.candidate(start) {
                self.emit(&mut output);
                self.ordinary = true;
            }
        }
        output.into()
    }

    pub fn finish(&mut self) -> LosslessString {
        let mut output = String::new();
        if !self.line.is_empty() {
            self.complete(&mut output);
        }
        self.emit(&mut output);
        self.ordinary = false;
        output.into()
    }

    fn candidate(&self, text: &str) -> bool {
        let prefix = |pattern: &str| pattern.starts_with(text) || text.starts_with(pattern);
        if let Some(fence) = self.fence {
            return prefix(fence);
        }
        prefix("**")
            || prefix("```")
            || prefix("~~~")
            || self.result && (prefix("{") || prefix("["))
            || CALLS.iter().any(|(name, _)| {
                name.starts_with(text)
                    || text.strip_prefix(name).is_some_and(|tail| {
                        let rest = tail.trim_start();
                        rest.is_empty() || rest.starts_with('{')
                    })
            })
    }

    fn emit(&mut self, output: &mut String) {
        output.push_str(&self.heading);
        self.heading.clear();
        output.push_str(&self.line);
        self.line.clear();
    }

    fn complete(&mut self, output: &mut String) {
        let line = self.line.trim();
        if let Some(fence) = self.fence {
            if line.starts_with(fence) {
                self.fence = None;
            }
        } else if let Some(fence) = ["```", "~~~"]
            .into_iter()
            .find(|marker| line.starts_with(marker))
        {
            self.fence = Some(fence);
        } else if line.starts_with("**") && line.ends_with("**") && line.len() > 4
            || line.is_empty() && !self.heading.is_empty()
        {
            self.heading.push_str(&self.line);
            self.line.clear();
            return;
        } else if call(line) || self.result && (line.is_empty() || output_record(line)) {
            self.removed = true;
            self.line.clear();
            self.heading.clear();
            self.result = true;
            return;
        }
        self.result = false;
        self.emit(output);
    }
}

fn call(line: &str) -> bool {
    let Some((name, args)) = line.split_once('{') else {
        return false;
    };
    let Some((_, required)) = CALLS.iter().find(|(tool, _)| *tool == name.trim_end()) else {
        return false;
    };
    let json = &line[line.len() - args.len() - 1..];
    serde_json::from_str::<serde_json::Value>(json).is_ok_and(|value| {
        value
            .get(*required)
            .is_some_and(serde_json::Value::is_string)
    })
}

fn output_record(line: &str) -> bool {
    let Ok(record) = serde_json::from_str::<serde_json::Value>(line) else {
        return false;
    };
    let content = |value: &serde_json::Value| value["type"] == "text" && value["text"].is_string();
    content(&record)
        || record
            .as_array()
            .is_some_and(|items| !items.is_empty() && items.iter().all(content))
}
