use super::spec::{
    self, Fault, IssueCode, MAX_BLOCKS, MAX_NESTING, MAX_RECORD_BYTES, MAX_RECORDS,
    MAX_TOTAL_BYTES, Record, Spec,
};
use super::{Component, fence, record as legacy_record};
use crate::{JsonValue, LosslessString, parse_json};

const MARKER: &str = "```ycoding-ui";
const MAX_TEXT_BYTES: usize = 256 * 1024;
const LEGACY_RECORDS: usize = 16;
const LEGACY_BYTES: usize = 64 * 1024;
const LEGACY_LINE: usize = 16 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub enum Segment {
    Text(String),
    Block(String),
    Legacy(usize),
    Issue(usize),
    Pending,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Issue {
    pub code: IssueCode,
    pub block: Option<String>,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BlockState {
    Open,
    Final,
    Invalid(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub id: String,
    pub revision: u32,
    pub state: BlockState,
    pub spec: Spec,
    pub issue: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Compiled {
    pub segments: Vec<Segment>,
    pub blocks: Vec<Block>,
    pub legacy: Vec<Component>,
    pub issues: Vec<Issue>,
}

impl Compiled {
    pub fn block(&self, id: &str) -> Option<&Block> {
        self.blocks.iter().find(|block| block.id == id)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
enum Fence {
    #[default]
    Prose,
    Example(u8, usize),
    Interface {
        attempts: usize,
    },
}

#[derive(Clone, Debug, Default)]
pub struct Compiler {
    compiled: Compiled,
    fence: Fence,
    line: String,
    tail: Vec<u8>,
    text_bytes: usize,
    legacy_records: usize,
    legacy_bytes: usize,
    records: usize,
    record_bytes: usize,
    exhausted: bool,
}

pub fn compile(text: &str) -> Compiled {
    let mut compiler = Compiler::default();
    compiler.push(text);
    compiler.finish()
}

impl Compiler {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_bytes(&mut self, bytes: &[u8]) {
        self.tail.extend_from_slice(bytes);
        let mut decoded = String::new();
        let mut rest = std::mem::take(&mut self.tail);
        loop {
            match std::str::from_utf8(&rest) {
                Ok(text) => {
                    decoded.push_str(text);
                    break;
                }
                Err(error) => {
                    let valid = error.valid_up_to();
                    decoded.push_str(std::str::from_utf8(&rest[..valid]).unwrap_or_default());
                    match error.error_len() {
                        Some(length) => {
                            decoded.push('\u{fffd}');
                            rest.drain(..valid + length);
                        }
                        None => {
                            self.tail = rest[valid..].to_vec();
                            break;
                        }
                    }
                }
            }
        }
        self.push(&decoded);
    }

    pub fn push(&mut self, text: &str) {
        let mut rest = text;
        while let Some(end) = rest.find('\n') {
            self.line.push_str(&rest[..end]);
            let mut line = std::mem::take(&mut self.line);
            if line.ends_with('\r') {
                line.pop();
            }
            self.consume(&line, true);
            rest = &rest[end + 1..];
        }
        self.line.push_str(rest);
    }

    pub fn snapshot(&self) -> Compiled {
        let mut compiled = self.compiled.clone();
        match self.fence {
            Fence::Interface { .. } => compiled.segments.push(Segment::Pending),
            Fence::Example(..) => text(&mut compiled.segments, &self.line),
            Fence::Prose => {
                let content = self.line.trim_start_matches(' ');
                let opener = self.line.len() - content.len() <= 3
                    && (content.starts_with('`') || content.starts_with('~'));
                if !opener {
                    text(&mut compiled.segments, self.line.trim_end_matches('\r'));
                }
            }
        }
        compiled
    }

    pub fn finish(mut self) -> Compiled {
        if !self.tail.is_empty() {
            self.tail.clear();
            self.push("\u{fffd}");
        }
        let line = std::mem::take(&mut self.line);
        let line = line.strip_suffix('\r').unwrap_or(&line);
        let closes = line == "```";
        if !line.is_empty() && (closes || !matches!(self.fence, Fence::Interface { .. })) {
            self.consume(line, false);
        }
        if matches!(self.fence, Fence::Interface { .. }) {
            self.issue(IssueCode::Partial, None, "fence", true);
        }
        self.compiled
    }

    fn issue(&mut self, code: IssueCode, block: Option<&str>, path: &str, inline: bool) -> usize {
        let index = self.compiled.issues.len();
        self.compiled.issues.push(Issue {
            code,
            block: block.map(Into::into),
            path: path.into(),
        });
        if inline {
            self.compiled.segments.push(Segment::Issue(index));
        }
        index
    }

    fn consume(&mut self, line: &str, newline: bool) {
        self.text_bytes += line.len() + usize::from(newline);
        if self.text_bytes > MAX_TEXT_BYTES && !self.exhausted {
            self.exhausted = true;
            self.issue(IssueCode::Limit, None, "text", false);
        }
        match self.fence.clone() {
            Fence::Prose if line == MARKER => {
                self.fence = Fence::Interface { attempts: 0 };
            }
            Fence::Prose => {
                if let Some((delimiter, width, _)) = fence(line) {
                    self.fence = Fence::Example(delimiter, width);
                }
                self.prose(line, newline);
            }
            Fence::Example(delimiter, width) => {
                let closes = fence(line).is_some_and(|(close, count, rest)| {
                    close == delimiter
                        && count >= width
                        && rest.trim_matches([' ', '\t']).is_empty()
                });
                if closes {
                    self.fence = Fence::Prose;
                }
                self.prose(line, newline);
            }
            Fence::Interface { attempts } if line == "```" => {
                if attempts == 0 {
                    self.issue(IssueCode::Malformed, None, "fence", true);
                }
                self.fence = Fence::Prose;
            }
            Fence::Interface { attempts } => {
                if line.trim_matches([' ', '\t']).is_empty() {
                    return;
                }
                self.fence = Fence::Interface {
                    attempts: attempts + 1,
                };
                if !self.exhausted {
                    self.record(line);
                }
            }
        }
    }

    fn prose(&mut self, line: &str, newline: bool) {
        let mut content = line.to_owned();
        if newline {
            content.push('\n');
        }
        text(&mut self.compiled.segments, &content);
    }

    fn record(&mut self, line: &str) {
        if line.len() > MAX_RECORD_BYTES {
            self.issue(IssueCode::Limit, None, "record", true);
            return;
        }
        let value = (depth(line) <= MAX_NESTING)
            .then(|| parse_json(line).ok())
            .flatten();
        let Some(value) = value else {
            self.issue(IssueCode::Malformed, None, "record", true);
            return;
        };
        let version = match &value {
            JsonValue::Object(map) => map.get(&LosslessString::from("v")),
            _ => None,
        };
        match version {
            Some(JsonValue::Number(version)) if *version == 1.0 => self.legacy(line),
            Some(JsonValue::Number(version)) if *version == 2.0 => self.current(line, &value),
            Some(JsonValue::Number(_)) => {
                self.issue(IssueCode::Unsupported, None, "$.v", true);
            }
            _ => {
                self.issue(IssueCode::Malformed, None, "$.v", true);
            }
        }
    }

    fn legacy(&mut self, line: &str) {
        self.legacy_records += 1;
        self.legacy_bytes += line.len();
        if self.legacy_records > LEGACY_RECORDS || self.legacy_bytes > LEGACY_BYTES {
            self.exhausted = true;
            self.issue(IssueCode::Limit, None, "legacy", true);
            return;
        }
        if line.len() > LEGACY_LINE {
            self.issue(IssueCode::Limit, None, "legacy", true);
            return;
        }
        let code = match legacy_record(line) {
            Ok(component)
                if self
                    .compiled
                    .legacy
                    .iter()
                    .all(|item| item.id != component.id) =>
            {
                self.compiled
                    .segments
                    .push(Segment::Legacy(self.compiled.legacy.len()));
                self.compiled.legacy.push(component);
                return;
            }
            Ok(_) => IssueCode::Malformed,
            Err(message) if message == super::UNSUPPORTED => IssueCode::Unsupported,
            Err(_) => IssueCode::Malformed,
        };
        self.issue(code, None, "legacy", true);
    }

    fn current(&mut self, line: &str, value: &JsonValue) {
        self.records += 1;
        self.record_bytes += line.len();
        if self.records > MAX_RECORDS || self.record_bytes > MAX_TOTAL_BYTES {
            self.exhausted = true;
            self.issue(IssueCode::Limit, None, "records", true);
            return;
        }
        let named = match value {
            JsonValue::Object(map) => {
                let text = |key: &str| match map.get(&LosslessString::from(key)) {
                    Some(JsonValue::String(text)) => text.as_str().map(str::to_owned),
                    _ => None,
                };
                text("id")
                    .filter(|_| text("op").as_deref() != Some("create"))
                    .filter(|id| self.compiled.block(id).is_some())
            }
            _ => None,
        };
        match spec::record(value) {
            Ok(record) => self.apply(record),
            Err(fault) => self.reject(fault, named.as_deref()),
        }
    }

    fn reject(&mut self, fault: Fault, block: Option<&str>) {
        let inline = block.is_none();
        let index = self.issue(fault.code, block, &fault.path, inline);
        if let Some(id) = block
            && let Some(found) = self.compiled.blocks.iter_mut().find(|item| item.id == id)
        {
            found.issue = Some(index);
        }
    }

    fn apply(&mut self, record: Record) {
        let id = record.id().to_owned();
        let position = self.compiled.blocks.iter().position(|block| block.id == id);
        let fail = |code: IssueCode| Fault {
            code,
            path: id.clone(),
        };
        let Some(position) = position else {
            let Record::Create { spec, .. } = record else {
                self.reject(fail(IssueCode::Reference), None);
                return;
            };
            if self.compiled.blocks.len() >= MAX_BLOCKS {
                self.reject(fail(IssueCode::Limit), None);
                return;
            }
            if let Err(fault) = spec::validate(&spec) {
                self.issue(fault.code, Some(&id), &fault.path, true);
                return;
            }
            self.compiled.segments.push(Segment::Block(id.clone()));
            self.compiled.blocks.push(Block {
                id,
                revision: 1,
                state: BlockState::Open,
                spec: *spec,
                issue: None,
            });
            return;
        };
        let block = &self.compiled.blocks[position];
        let outcome = match record {
            Record::Create { .. } => Err(fail(IssueCode::Duplicate)),
            Record::Patch { base, .. }
            | Record::Finalize { base, .. }
            | Record::Invalidate { base, .. }
                if base != block.revision =>
            {
                Err(fail(IssueCode::Revision))
            }
            Record::Invalidate { reason, .. } if !matches!(block.state, BlockState::Invalid(_)) => {
                Ok((
                    block.spec.clone(),
                    block.revision,
                    BlockState::Invalid(reason),
                ))
            }
            Record::Finalize { .. } if block.state == BlockState::Open => {
                Ok((block.spec.clone(), block.revision, BlockState::Final))
            }
            Record::Patch { patch, .. } if block.state == BlockState::Open => {
                let next = spec::apply(&block.spec, &patch);
                spec::validate(&next).map(|()| (next, block.revision + 1, BlockState::Open))
            }
            _ => Err(fail(IssueCode::Transition)),
        };
        match outcome {
            Ok((spec, revision, state)) => {
                let block = &mut self.compiled.blocks[position];
                block.spec = spec;
                block.revision = revision;
                block.state = state;
                block.issue = None;
            }
            Err(fault) => self.reject(fault, Some(&id)),
        }
    }
}

fn text(segments: &mut Vec<Segment>, content: &str) {
    if content.is_empty() {
        return;
    }
    if let Some(Segment::Text(existing)) = segments.last_mut() {
        existing.push_str(content);
        return;
    }
    segments.push(Segment::Text(content.into()));
}

fn depth(line: &str) -> usize {
    let mut quoted = false;
    let mut escaped = false;
    let mut current = 0usize;
    let mut deepest = 0;
    for byte in line.bytes() {
        match byte {
            _ if escaped => escaped = false,
            b'\\' if quoted => escaped = true,
            b'"' => quoted = !quoted,
            _ if quoted => (),
            b'{' | b'[' => {
                current += 1;
                deepest = deepest.max(current);
            }
            b'}' | b']' => current = current.saturating_sub(1),
            _ => (),
        }
    }
    deepest
}
