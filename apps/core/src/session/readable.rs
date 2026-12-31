use std::collections::VecDeque;
use ycoding_schema::{
    JsonObject, JsonValue, LosslessString, llm::ToolContent, session_message, stringify_json,
};

use session_message::{AssistantContent, AssistantTool, Info, ToolState};
use ycoding_store::session::Message;

const CHUNK: usize = 4 * 1024;

/// Receives the readable text of a message piece by piece.
pub trait Reader {
    fn push(&mut self, piece: &str);

    /// A new paragraph begins, and whether a search may stop in it.
    fn paragraph(&mut self, _searchable: bool) {}

    fn for_model(&self) -> bool {
        false
    }
}

/// The part of a text that streams past, cut between characters.
pub struct Part {
    pub text: String,
    pub total: u64,
    from: u64,
    to: u64,
    start: Option<u64>,
    for_model: bool,
}

impl Part {
    pub fn new(offset: u64, limit: u64) -> Self {
        Self {
            text: String::new(),
            total: 0,
            from: offset,
            to: offset.saturating_add(limit),
            start: None,
            for_model: false,
        }
    }

    pub fn for_model(offset: u64, limit: u64) -> Self {
        Self {
            for_model: true,
            ..Self::new(offset, limit)
        }
    }

    pub fn offset(&self) -> u64 {
        self.start.unwrap_or(self.total)
    }

    /// Where the rest begins.
    pub fn next(&self) -> Option<u64> {
        let end = self.offset() + self.text.len() as u64;
        (end < self.total).then_some(end)
    }
}

impl Reader for Part {
    fn push(&mut self, piece: &str) {
        let at = self.total;
        self.total += piece.len() as u64;
        if self.total <= self.from || (self.start.is_some() && at >= self.to) {
            return;
        }
        let floor = |place: u64| {
            let mut index = usize::try_from(place.saturating_sub(at))
                .unwrap_or(usize::MAX)
                .min(piece.len());
            while !piece.is_char_boundary(index) {
                index -= 1;
            }
            index
        };
        let low = floor(self.from);
        let mut high = floor(self.to).max(low);
        if self.start.is_none() && high == low {
            high = low + piece[low..].chars().next().map_or(0, char::len_utf8);
        }
        self.start.get_or_insert(at + low as u64);
        self.text.push_str(&piece[low..high]);
    }

    fn for_model(&self) -> bool {
        self.for_model
    }
}

/// A place in a nested value and whether nothing of that level was visited yet.
enum Level<'a> {
    Object(std::slice::Iter<'a, (LosslessString, JsonValue)>, bool),
    Array(std::slice::Iter<'a, JsonValue>, bool),
}

pub fn lossless(out: &mut impl Reader, text: &LosslessString) {
    if let Some(text) = text.as_str() {
        return out.push(text);
    }
    let mut chunk = String::with_capacity(CHUNK);
    for unit in char::decode_utf16(text.code_units()) {
        chunk.push(unit.unwrap_or(char::REPLACEMENT_CHARACTER));
        if chunk.len() >= CHUNK {
            out.push(&chunk);
            chunk.clear();
        }
    }
    out.push(&chunk);
}

fn json_string(out: &mut impl Reader, text: &LosslessString) {
    out.push("\"");
    let mut chunk = Vec::with_capacity(CHUNK);
    let mut flush = |chunk: &mut Vec<u16>| {
        let text = LosslessString::from_utf16(std::mem::take(chunk));
        let quoted = stringify_json(&JsonValue::String(text));
        out.push(&quoted[1..quoted.len() - 1]);
    };
    for unit in text.code_units() {
        let pair =
            (0xdc00..=0xdfff).contains(&unit) && matches!(chunk.last(), Some(0xd800..=0xdbff));
        if chunk.len() >= CHUNK && !pair {
            flush(&mut chunk);
        }
        chunk.push(unit);
    }
    flush(&mut chunk);
    out.push("\"");
}

/// Writes a value as JSON. Holds one position per level of nesting, however wide a level is.
pub fn json(out: &mut impl Reader, value: &JsonValue) {
    let mut open = Vec::new();
    begin(out, &mut open, value);
    nested(out, open);
}

/// Writes a stored message as JSON without decoding or copying it.
pub fn record(out: &mut impl Reader, row: &Message) {
    out.push("{\"id\":");
    json_string(out, &row.id);
    out.push(",\"type\":");
    json_string(out, &row.type_);
    if let JsonValue::Object(data) = &row.data {
        for (key, value) in data.iter() {
            out.push(",");
            json_string(out, key);
            out.push(":");
            json(out, value);
        }
    }
    out.push("}");
}

fn object(out: &mut impl Reader, object: &JsonObject) {
    out.push("{");
    nested(out, vec![Level::Object(object.iter(), true)]);
}

fn begin<'a>(out: &mut impl Reader, open: &mut Vec<Level<'a>>, value: &'a JsonValue) {
    match value {
        JsonValue::String(text) => json_string(out, text),
        JsonValue::Object(object) => {
            out.push("{");
            open.push(Level::Object(object.iter(), true));
        }
        JsonValue::Array(items) => {
            out.push("[");
            open.push(Level::Array(items.iter(), true));
        }
        scalar => out.push(&stringify_json(scalar)),
    }
}

fn nested<'a>(out: &mut impl Reader, mut open: Vec<Level<'a>>) {
    while let Some(level) = open.last_mut() {
        let (next, first, end) = match level {
            Level::Object(entries, first) => (
                entries.next().map(|(key, value)| (Some(key), value)),
                first,
                "}",
            ),
            Level::Array(items, first) => (items.next().map(|value| (None, value)), first, "]"),
        };
        let Some((key, value)) = next else {
            out.push(end);
            open.pop();
            continue;
        };
        if !std::mem::replace(first, false) {
            out.push(",");
        }
        if let Some(key) = key {
            json_string(out, key);
            out.push(":");
        }
        begin(out, &mut open, value);
    }
}

struct Walk<'a, R> {
    out: &'a mut R,
    started: bool,
}

impl<R: Reader> Walk<'_, R> {
    fn paragraph(&mut self, searchable: bool) {
        self.out.paragraph(false);
        if std::mem::replace(&mut self.started, true) {
            self.out.push("\n\n");
        }
        self.out.paragraph(searchable);
    }

    fn text(&mut self, text: &LosslessString, searchable: bool) {
        if !text.is_empty() {
            self.paragraph(searchable);
            lossless(self.out, text);
        }
    }

    fn tool(&mut self, tool: &AssistantTool) {
        self.paragraph(true);
        if !self.out.for_model()
            && let Some(label) = media_label(tool)
        {
            return self.out.push(label);
        }
        lossless(self.out, &tool.name);
        self.out.push(" ");
        let (input, content, result) = match &tool.state {
            ToolState::Streaming(state) => return lossless(self.out, &state.input),
            ToolState::Running(state) => (&state.input, &state.content, None),
            ToolState::Completed(state) => (&state.input, &state.content, state.result.as_ref()),
            ToolState::Error(state) => (&state.input, &state.content, state.result.as_ref()),
        };
        object(self.out, input);
        for item in content {
            match item {
                ToolContent::Text(item) => self.text(&item.text, true),
                ToolContent::File(item) => {
                    self.text(item.name.as_ref().unwrap_or(&item.mime), true);
                }
            }
        }
        match result {
            Some(JsonValue::String(text)) if content.is_empty() => self.text(text, true),
            Some(result) if content.is_empty() && *result != JsonValue::Null => {
                self.paragraph(true);
                json(self.out, result);
            }
            _ => {}
        }
        if let ToolState::Error(state) = &tool.state {
            self.text(&state.error.message, true);
        }
    }
}

fn media_label(tool: &AssistantTool) -> Option<&'static str> {
    match tool.name.as_str()? {
        "image_gen" => Some("Image"),
        "video_gen" => Some("Video"),
        "execute" => {
            let structured = match &tool.state {
                ToolState::Streaming(_) => return Some("Execute"),
                ToolState::Running(state) => &state.structured,
                ToolState::Completed(state) => &state.structured,
                ToolState::Error(state) => &state.structured,
            };
            let Some(JsonValue::Array(calls)) = structured.get(&"toolCalls".into()) else {
                return None;
            };
            let mut image = false;
            let mut video = false;
            for call in calls {
                let JsonValue::Object(fields) = call else {
                    continue;
                };
                for key in ["name", "tool"] {
                    if let Some(JsonValue::String(name)) = fields.get(&key.into()) {
                        image |= name.as_str() == Some("image_gen");
                        video |= name.as_str() == Some("video_gen");
                    }
                }
            }
            match (image, video) {
                (true, true) => Some("Image · Video"),
                (true, false) => Some("Image"),
                (false, true) => Some("Video"),
                (false, false) => None,
            }
        }
        _ => None,
    }
}

/// Calls no client shows: goal bookkeeping and a skill that was active already.
fn shown(tool: &AssistantTool) -> bool {
    match tool.name.as_str() {
        Some("goal") => false,
        Some("skill") => !matches!(
            &tool.state,
            ToolState::Completed(state)
                if state.structured.get(&"alreadyActive".into()) == Some(&JsonValue::Bool(true))
        ),
        _ => true,
    }
}

pub(crate) fn history_action(value: &JsonValue) -> bool {
    matches!(value, JsonValue::Object(fields) if matches!(fields.get(&"action".into()), Some(JsonValue::String(action)) if action.as_str() == Some("history")))
}

pub(crate) fn history_call(call: &JsonValue) -> bool {
    let JsonValue::Object(fields) = call else {
        return false;
    };
    ["tool", "name"].iter().any(|field| {
        matches!(fields.get(&(*field).into()), Some(JsonValue::String(name)) if matches!(name.as_str(), Some("session_control" | "tools.session_control")))
    }) && ["input", "structured"].iter().any(|field| fields.get(&(*field).into()).is_some_and(history_action))
}

fn model_tool(tool: &AssistantTool) -> bool {
    match tool.name.as_str() {
        Some("session_control") => false,
        Some("execute") => {
            let (input, structured) = match &tool.state {
                ToolState::Streaming(_) | ToolState::Running(_) => return false,
                ToolState::Completed(state) => (&state.input, &state.structured),
                ToolState::Error(state) => (&state.input, &state.structured),
            };
            if let Some(JsonValue::Array(calls)) = structured.get(&"toolCalls".into())
                && calls.iter().any(history_call)
            {
                return false;
            }
            !matches!(input.get(&"code".into()), Some(JsonValue::String(code)) if code.as_str().is_some_and(|code| code.contains("session_control") && code.contains("history")))
        }
        _ => true,
    }
}

/// Reads what a person can read of a message, in reading order and without copying it. Search and
/// parts of a large message count their positions in this text. Calls no client shows aren't in it.
pub fn read(info: &Info, out: &mut impl Reader) {
    let mut walk = Walk {
        out,
        started: false,
    };
    match info {
        Info::User(message) => walk.text(&message.text, true),
        Info::Synthetic(message) => walk.text(&message.text, false),
        Info::System(message) => walk.text(&message.text, false),
        Info::Skill(message) => walk.text(&message.text, false),
        Info::Shell(message) => {
            walk.text(&message.command, true);
            if let Some(output) = &message.output {
                walk.text(&output.output, true);
            }
        }
        Info::Assistant(message) => {
            for part in &message.content {
                match part {
                    AssistantContent::Text(part) => walk.text(&part.text, true),
                    AssistantContent::Tool(tool)
                        if shown(tool) && (!walk.out.for_model() || model_tool(tool)) =>
                    {
                        walk.tool(tool);
                    }
                    AssistantContent::Reasoning(_) | AssistantContent::Tool(_) => {}
                }
            }
        }
        Info::AgentSelected(_) | Info::ModelSelected(_) | Info::Compaction(_) => {}
    }
}

fn folded(letter: char) -> impl Iterator<Item = char> {
    letter.to_lowercase().map(|letter| match letter {
        'ς' => 'σ',
        letter => letter,
    })
}

/// Text to look for, whatever its case.
pub struct Needle {
    letters: Vec<char>,
    /// How many letters still match when the one after them does not.
    fallback: Vec<usize>,
    for_model: bool,
}

impl Needle {
    pub fn new(text: &str) -> Option<Self> {
        let letters: Vec<_> = text.trim().chars().flat_map(folded).collect();
        if letters.is_empty() {
            return None;
        }
        let mut fallback = vec![0; letters.len()];
        let mut held = 0;
        for at in 1..letters.len() {
            while held > 0 && letters[at] != letters[held] {
                held = fallback[held - 1];
            }
            held += usize::from(letters[at] == letters[held]);
            fallback[at] = held;
        }
        Some(Self {
            letters,
            fallback,
            for_model: false,
        })
    }

    pub fn for_model(text: &str) -> Option<Self> {
        Some(Self {
            for_model: true,
            ..Self::new(text)?
        })
    }

    pub(super) fn normalized(&self) -> String {
        self.letters.iter().collect()
    }

    /// Where the first match at or after `from` begins, and where it ends.
    pub fn find(&self, info: &Info, from: u64) -> Option<(u64, u64)> {
        let mut search = Search {
            needle: self,
            from,
            at: 0,
            held: 0,
            starts: VecDeque::with_capacity(self.letters.len()),
            searchable: false,
            found: None,
        };
        read(info, &mut search);
        search.found
    }
}

struct Search<'a> {
    needle: &'a Needle,
    from: u64,
    at: u64,
    held: usize,
    /// Where each of the last letters began.
    starts: VecDeque<u64>,
    searchable: bool,
    found: Option<(u64, u64)>,
}

impl Reader for Search<'_> {
    fn push(&mut self, piece: &str) {
        let begin = self.at;
        self.at += piece.len() as u64;
        if self.found.is_some() || !self.searchable || self.at <= self.from {
            return;
        }
        let mut skip = usize::try_from(self.from.saturating_sub(begin)).unwrap_or(usize::MAX);
        while !piece.is_char_boundary(skip) {
            skip += 1;
        }
        for (index, letter) in piece[skip..].char_indices() {
            let start = begin + (skip + index) as u64;
            for folded in folded(letter) {
                if self.starts.len() == self.needle.letters.len() {
                    self.starts.pop_front();
                }
                self.starts.push_back(start);
                while self.held > 0 && folded != self.needle.letters[self.held] {
                    self.held = self.needle.fallback[self.held - 1];
                }
                self.held += usize::from(folded == self.needle.letters[self.held]);
                if self.held == self.needle.letters.len() {
                    self.found = Some((self.starts[0], start + letter.len_utf8() as u64));
                    return;
                }
            }
        }
    }

    fn paragraph(&mut self, searchable: bool) {
        self.searchable = searchable;
        self.held = 0;
        self.starts.clear();
    }

    fn for_model(&self) -> bool {
        self.needle.for_model
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ycoding_schema::{DomainDecode, parse_json};

    struct Whole(String);

    impl Reader for Whole {
        fn push(&mut self, piece: &str) {
            self.0.push_str(piece);
        }
    }

    fn info(json: &str) -> Info {
        Info::decode(&parse_json(json).unwrap()).unwrap()
    }

    fn assistant(content: &str) -> Info {
        info(&format!(
            r#"{{"id":"msg_1","type":"assistant","time":{{"created":1,"completed":2}},"agent":"build",
            "model":{{"id":"m","providerID":"p"}},"content":[{content}]}}"#
        ))
    }

    fn hit(message: &Info, needle: &str, from: u64) -> Option<String> {
        let mut text = Whole(String::new());
        read(message, &mut text);
        Needle::new(needle)
            .unwrap()
            .find(message, from)
            .map(|(start, end)| text.0[start as usize..end as usize].to_owned())
    }

    #[test]
    fn media_calls_do_not_expose_private_prompts_or_untrusted_receipts_in_history_search() {
        for (name, child) in [
            ("image_gen", "image_gen"),
            ("video_gen", "video_gen"),
            ("execute", "image_gen"),
            ("execute", "video_gen"),
        ] {
            let content = serde_json::json!({"type":"tool","id":"call","name":name,"time":{"created":1},"state":{"status":"completed","input":{"code":"private-marker"},"structured":{"toolCalls":[{"name":child,"status":"completed"}]},"content":[{"type":"text","text":"private-receipt"}]}});
            let message = assistant(&content.to_string());
            assert_eq!(hit(&message, "private", 0), None);
            let mut model = Part::for_model(0, 4096);
            read(&message, &mut model);
            assert!(model.text.contains("private-marker"));
            let label = if child == "image_gen" {
                "Image"
            } else {
                "Video"
            };
            assert!(hit(&message, label, 0).is_some());
        }
    }

    #[test]
    fn a_match_far_inside_a_large_tool_result_is_found_at_its_exact_place() {
        let filler = "ก".repeat(1 << 20);
        let content = format!(
            r#"{{"type":"tool","id":"call","name":"read","time":{{"created":1}},"state":{{"status":"completed",
            "input":{{"path":"a"}},"structured":{{}},"content":[{{"type":"text","text":"{filler}aab ÉCLAIR-aabaac{filler}"}}]}}}}"#
        );
        let message = assistant(&content);
        assert_eq!(
            hit(&message, " éclair-AABAAC ", 0).unwrap(),
            "ÉCLAIR-aabaac"
        );
        assert_eq!(hit(&message, "aabaac", 0).unwrap(), "aabaac");
        let (start, _) = Needle::new("aab").unwrap().find(&message, 0).unwrap();
        let (next, _) = Needle::new("aab")
            .unwrap()
            .find(&message, start + 1)
            .unwrap();
        assert_eq!(next - start, "aab ÉCLAIR-".len() as u64);
        assert_eq!(hit(&message, "aab", next + 1), None);
    }

    #[test]
    fn a_result_without_content_is_read_and_hidden_text_is_never_a_match() {
        let message = assistant(
            r#"{"type":"reasoning","text":"secret one"},
            {"type":"tool","id":"a","name":"goal","time":{"created":1},"state":{"status":"completed","input":{"text":"secret two"},"structured":{},"content":[]}},
            {"type":"tool","id":"b","name":"skill","time":{"created":1},"state":{"status":"completed","input":{"id":"secret three"},"structured":{"alreadyActive":true},"content":[]}},
            {"type":"tool","id":"c","name":"query","time":{"created":1},"state":{"status":"completed","input":{},"structured":{},"content":[],"result":{"rows":["shown"]}}},
            {"type":"text","text":"end"}"#,
        );
        let mut text = Whole(String::new());
        read(&message, &mut text);
        assert_eq!(text.0, "query {}\n\n{\"rows\":[\"shown\"]}\n\nend");
        assert_eq!(
            Needle::new("query").unwrap().find(&message, 0),
            Some((0, 5))
        );
        assert_eq!(hit(&message, "SHOWN", 0).unwrap(), "shown");
        assert_eq!(hit(&message, "secret", 0), None);
        assert_eq!(hit(&message, "shown\"]}\n\nend", 0), None);
        for hidden in [
            r#"{"id":"msg_1","type":"system","time":{"created":1},"text":"secret"}"#,
            r#"{"id":"msg_1","type":"synthetic","time":{"created":1},"text":"secret"}"#,
        ] {
            assert_eq!(hit(&info(hidden), "secret", 0), None);
        }
    }

    #[test]
    fn a_match_is_found_across_pieces_and_whatever_its_case() {
        let user = |text: &str| {
            info(&format!(
                r#"{{"id":"msg_1","type":"user","time":{{"created":1}},"text":"{text}"}}"#
            ))
        };
        assert_eq!(hit(&user("İSTANBUL ΟΔΟΣ"), "οδοσ", 0).unwrap(), "ΟΔΟΣ");
        assert_eq!(hit(&user("ab İSTANBUL"), "istanbul", 0), None);
        let long = format!("{}needle", "x".repeat(CHUNK - 3));
        assert_eq!(
            hit(&user(&format!("{long}\\ud800")), "needle", 0).unwrap(),
            "needle"
        );
        assert!(Needle::new("  ").is_none());
    }
}
