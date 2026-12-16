use crate::{
    DecodeError, DecodeErrorKind, DomainDecode, JsonPath, JsonValue, LosslessString, ObjectDecoder,
    parse_json,
};

pub mod eval;
pub mod spec;
pub mod stream;

pub use stream::{Block, BlockState, Compiled, Compiler, Issue, Segment, compile};

const MARKER: &str = "```ycoding-ui";
const PARTIAL: &str = "Partial UI composition";
const UNSUPPORTED: &str = "Unsupported UI component";
const MALFORMED: &str = "Malformed UI component";
const LIMIT: &str = "UI composition limit exceeded";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Composition {
    pub components: Vec<Component>,
    pub issue: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Component {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub text: String,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub operation: Option<String>,
}

pub fn composition(text: &str) -> Composition {
    let mut result = Composition::default();
    if !text.contains(MARKER) {
        return result;
    }
    if text.len() > 256 * 1024 {
        result.issue = Some(LIMIT.into());
        return result;
    }
    let mut bytes = 0;
    let mut records = 0;
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if line != MARKER {
            if let Some((delimiter, width, _)) = fence(line) {
                lines.find(|line| {
                    fence(line).is_some_and(|(close, count, rest)| {
                        close == delimiter
                            && count >= width
                            && rest.trim_matches([' ', '\t']).is_empty()
                    })
                });
            }
            continue;
        }
        let before = records;
        loop {
            let Some(line) = lines.next() else {
                result.issue = Some(PARTIAL.into());
                return result;
            };
            if line == "```" {
                if records == before {
                    result.issue.get_or_insert_with(|| MALFORMED.into());
                }
                break;
            }
            bytes += line.len();
            let blank = line.trim_matches([' ', '\t']).is_empty();
            records += usize::from(!blank);
            if records > 16 || bytes > 64 * 1024 {
                result.issue = Some(LIMIT.into());
                return result;
            }
            if line.len() > 16 * 1024 {
                result.issue.get_or_insert_with(|| LIMIT.into());
                continue;
            }
            if blank {
                continue;
            }
            let issue = match record(line) {
                Ok(component) if result.components.iter().any(|item| item.id == component.id) => {
                    MALFORMED
                }
                Ok(component) => {
                    result.components.push(component);
                    continue;
                }
                Err(issue) => issue,
            };
            result.issue.get_or_insert_with(|| issue.into());
        }
    }
    result
}

fn fence(line: &str) -> Option<(u8, usize, &str)> {
    let content = line.trim_start_matches(' ');
    let &delimiter = content.as_bytes().first()?;
    if line.len() - content.len() > 3 || !matches!(delimiter, b'`' | b'~') {
        return None;
    }
    let rest = content.trim_start_matches(char::from(delimiter));
    let width = content.len() - rest.len();
    (width >= 3 && !(delimiter == b'`' && rest.contains('`'))).then_some((delimiter, width, rest))
}

fn record(line: &str) -> Result<Component, &'static str> {
    let mut quoted = false;
    let mut escaped = false;
    let mut depth = 0;
    for byte in line.bytes() {
        match byte {
            _ if escaped => escaped = false,
            b'\\' if quoted => escaped = true,
            b'"' => quoted = !quoted,
            _ if quoted => (),
            b'{' | b'[' => {
                depth += 1;
                if depth > 3 {
                    return Err(MALFORMED);
                }
            }
            b'}' | b']' if depth == 0 => return Err(MALFORMED),
            b'}' | b']' => depth -= 1,
            _ => (),
        }
    }
    let value = parse_json(line).map_err(|_| MALFORMED)?;
    Component::decode(&value).map_err(|error| match error.kind {
        DecodeErrorKind::Literal(_) => UNSUPPORTED,
        _ => MALFORMED,
    })
}

impl DomainDecode for Component {
    fn decode_at(value: &JsonValue, path: &JsonPath) -> Result<Self, DecodeError> {
        let fields = ObjectDecoder::new(value, path)?;
        if fields.field::<f64>("v")? != 1.0 {
            return Err(path
                .key("v")
                .error(DecodeErrorKind::Literal(vec![JsonValue::Number(1.0)])));
        }
        let kind = fields.tag(
            "kind",
            &[
                "code", "diff", "tool", "test", "terminal", "chart", "table", "diagram", "artifact",
            ],
        )?;
        let kind = String::try_from(kind)
            .map_err(|_| path.key("kind").error(DecodeErrorKind::Expected("UTF-8")))?;
        let grid = matches!(kind.as_str(), "chart" | "diagram" | "table" | "artifact");
        if let JsonValue::Object(object) = value {
            for (key, _) in object.iter() {
                match key.as_str() {
                    Some("v" | "id" | "kind" | "title" | "text") => (),
                    Some("columns" | "rows") if grid => (),
                    Some("operation") if kind == "artifact" => (),
                    _ => {
                        return Err(path
                            .key(key.clone())
                            .error(DecodeErrorKind::Expected("component field")));
                    }
                }
            }
        }
        let id = string(fields.field("id")?, &path.key("id"), 1, 64, false)?;
        if !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        {
            return Err(path
                .key("id")
                .error(DecodeErrorKind::Expected("component id")));
        }
        let title = string(fields.field("title")?, &path.key("title"), 1, 160, false)?;
        if title
            .trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
            .is_empty()
        {
            return Err(path
                .key("title")
                .error(DecodeErrorKind::Expected("nonblank title")));
        }
        let text = string(fields.field("text")?, &path.key("text"), 1, 8192, true)?;
        let mut component = Self {
            id,
            kind,
            title,
            text,
            ..Self::default()
        };
        if !grid {
            return Ok(component);
        }
        let pair = matches!(component.kind.as_str(), "chart" | "diagram");
        let columns: Vec<LosslessString> = fields.field("columns")?;
        let width = columns.len();
        if !(1..=8).contains(&width) || (pair && width != 2) {
            return Err(path
                .key("columns")
                .error(DecodeErrorKind::Expected("component column count")));
        }
        component.columns = strings(columns, &path.key("columns"), 1, 80)?;
        let rows: Vec<Vec<LosslessString>> = fields.field("rows")?;
        if !(1..=64).contains(&rows.len()) {
            return Err(path.key("rows").error(DecodeErrorKind::Length {
                minimum: 1,
                maximum: 64,
            }));
        }
        for (index, row) in rows.into_iter().enumerate() {
            let row_path = path.key("rows").index(index);
            if row.len() != width {
                return Err(row_path.error(DecodeErrorKind::Length {
                    minimum: width,
                    maximum: width,
                }));
            }
            let row = strings(row, &row_path, usize::from(pair), 256)?;
            if (component.kind == "chart" || (component.kind == "artifact" && index == 0))
                && !decimal(&row[width - 1])
            {
                return Err(row_path
                    .index(width - 1)
                    .error(DecodeErrorKind::Expected("finite decimal")));
            }
            component.rows.push(row);
        }
        if component.kind == "artifact" {
            let operation: LosslessString = fields.field("operation")?;
            let Some(operation @ ("add" | "subtract" | "multiply" | "divide")) = operation.as_str()
            else {
                return Err(path
                    .key("operation")
                    .error(DecodeErrorKind::Expected("artifact operation")));
            };
            component.operation = Some(operation.into());
        }
        Ok(component)
    }
}

fn strings(
    values: Vec<LosslessString>,
    path: &JsonPath,
    min: usize,
    max: usize,
) -> Result<Vec<String>, DecodeError> {
    values
        .into_iter()
        .enumerate()
        .map(|(i, value)| string(value, &path.index(i), min, max, false))
        .collect()
}

fn string(
    value: LosslessString,
    path: &JsonPath,
    minimum: usize,
    maximum: usize,
    multiline: bool,
) -> Result<String, DecodeError> {
    let text =
        String::try_from(value).map_err(|_| path.error(DecodeErrorKind::Expected("UTF-8")))?;
    if !(minimum..=maximum).contains(&text.len()) {
        return Err(path.error(DecodeErrorKind::Length { minimum, maximum }));
    }
    if text.chars().any(|c| {
        (c.is_control() && !(multiline && matches!(c, '\n' | '\r' | '\t')))
            || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    }) {
        return Err(path.error(DecodeErrorKind::Expected("safe text")));
    }
    Ok(text)
}

fn decimal(input: &str) -> bool {
    let unsigned = input.strip_prefix('-').unwrap_or(input);
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let valid = match unsigned.split_once('.') {
        Some((whole, fraction)) => digits(whole) && digits(fraction),
        None => digits(unsigned),
    };
    valid && input.parse::<f64>().is_ok_and(f64::is_finite)
}
