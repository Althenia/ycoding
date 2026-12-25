//! Reads every message of a Session page by page, as one consistent version.
use crate::{Domain, JsonValue, to_json, transcript};
use serde_json::{Value, json};
use std::{collections::HashSet, io};
use ycoding_protocol::transcript::segment_revision;

const PAGE: usize = 200;
const PART: u64 = 2 * 1024 * 1024;
const ATTEMPTS: usize = 3;

pub enum Step {
    /// A version begins, also after an earlier one turned out to be mixed. What was taken before is
    /// void.
    Start(JsonValue),
    Message(JsonValue),
}

struct Version {
    digest: String,
    last: Option<String>,
}

impl Version {
    fn new() -> Self {
        Self {
            digest: String::new(),
            last: None,
        }
    }

    fn add(&mut self, id: &str, revision: &str) {
        self.digest = segment_revision(format!("{}{id}\0{revision}", self.digest).as_bytes());
    }
}

struct Row {
    id: String,
    revision: String,
    shortened: bool,
}

struct Page {
    session: JsonValue,
    rows: Vec<Row>,
    messages: Vec<JsonValue>,
    after: Option<String>,
}

pub async fn read(
    session: &str,
    matching_contract: bool,
    request: impl AsyncFn(&'static str, Value) -> io::Result<Domain>,
    mut take: impl FnMut(Step) -> io::Result<()>,
) -> io::Result<()> {
    let client = &request;
    if !matching_contract {
        return backwards(client, session, &mut take).await;
    }
    for _ in 0..ATTEMPTS {
        let version = version(client, session).await?;
        if pages(client, session, &version, &mut take).await? {
            return Ok(());
        }
    }
    Err(changing())
}

fn changing() -> io::Error {
    io::Error::other("The Session kept changing while it was read. Try again when it is idle")
}

struct Window {
    session: JsonValue,
    messages: Vec<JsonValue>,
    before: Option<String>,
}

async fn backwards(
    client: &impl AsyncFn(&'static str, Value) -> io::Result<Domain>,
    session: &str,
    take: &mut impl FnMut(Step) -> io::Result<()>,
) -> io::Result<()> {
    'version: for _ in 0..ATTEMPTS {
        let newest = window(client, session, None).await?;
        let mut older = Vec::new();
        let mut cursors = HashSet::new();
        let mut seen: HashSet<_> = ids(&newest.messages)?.into_iter().collect();
        if seen.len() != newest.messages.len() {
            return Err(invalid());
        }
        let mut before = newest.before;
        while let Some(cursor) = before {
            if !cursors.insert(cursor.clone()) {
                return Err(invalid());
            }
            let page = window(client, session, Some(&cursor)).await?;
            let found = ids(&page.messages)?;
            let keep = found
                .iter()
                .map(|id| seen.insert(id.clone()))
                .collect::<Vec<_>>();
            older.push((cursor, found, keep));
            before = page.before;
        }
        take(Step::Start(newest.session))?;
        for (cursor, found, keep) in older.into_iter().rev() {
            let page = window(client, session, Some(&cursor)).await?;
            if ids(&page.messages)? != found {
                continue 'version;
            }
            for (message, keep) in page.messages.into_iter().zip(keep) {
                if keep {
                    take(Step::Message(message))?;
                }
            }
        }
        return newest
            .messages
            .into_iter()
            .try_for_each(|message| take(Step::Message(message)));
    }
    Err(changing())
}

async fn window(
    client: &impl AsyncFn(&'static str, Value) -> io::Result<Domain>,
    session: &str,
    before: Option<&str>,
) -> io::Result<Window> {
    let mut query = json!({"limit": PAGE});
    if let Some(before) = before {
        query["before"] = json!(before);
    }
    let mut result = call(
        client,
        "session.snapshot",
        json!({"params":{"sessionID":session},"query":query}),
    )
    .await?;
    let mut data = member(&mut result, "data")?;
    if field(&data, "session").and_then(id) != Some(session) {
        return Err(invalid());
    }
    Ok(Window {
        before: text(&data, "before"),
        session: member(&mut data, "session")?,
        messages: list(&mut data, "messages")?,
    })
}

fn ids(messages: &[JsonValue]) -> io::Result<Vec<String>> {
    messages
        .iter()
        .map(|message| id(message).map(str::to_owned).ok_or_else(invalid))
        .collect()
}

/// Everything up to the newest message. That one may still grow, so only its ID counts.
async fn version(
    client: &impl AsyncFn(&'static str, Value) -> io::Result<Domain>,
    session: &str,
) -> io::Result<Version> {
    let mut version = Version::new();
    let mut newest: Option<Row> = None;
    let mut cursors = HashSet::new();
    let mut after = None;
    loop {
        let page = page(client, session, after.as_deref(), false).await?;
        for row in page.rows {
            if let Some(row) = newest.replace(row) {
                version.add(&row.id, &row.revision);
            }
        }
        after = page.after;
        if let Some(cursor) = &after
            && !cursors.insert(cursor.clone())
        {
            return Err(invalid());
        }
        if after.is_none() {
            version.last = newest.map(|row| row.id);
            return Ok(version);
        }
    }
}

/// Whether the messages handed out are the ones of `version`.
async fn pages(
    client: &impl AsyncFn(&'static str, Value) -> io::Result<Domain>,
    session: &str,
    version: &Version,
    take: &mut impl FnMut(Step) -> io::Result<()>,
) -> io::Result<bool> {
    let mut seen = Version::new();
    let mut after = None;
    let mut started = false;
    let mut cursors = HashSet::new();
    loop {
        let page = page(client, session, after.as_deref(), true).await?;
        if !started {
            take(Step::Start(page.session))?;
            started = true;
        }
        let Some(last) = version.last.as_deref() else {
            return Ok(true);
        };
        for (row, message) in page.rows.into_iter().zip(page.messages) {
            let newest = row.id == last;
            let message = if row.shortened {
                record(client, session, &row, newest).await?
            } else {
                Some(message)
            };
            let Some(message) = message else {
                return Ok(false);
            };
            take(Step::Message(message))?;
            if newest {
                return Ok(seen.digest == version.digest);
            }
            seen.add(&row.id, &row.revision);
        }
        after = page.after;
        if after
            .as_ref()
            .is_none_or(|cursor| !cursors.insert(cursor.clone()))
        {
            return Ok(false);
        }
    }
}

async fn page(
    client: &impl AsyncFn(&'static str, Value) -> io::Result<Domain>,
    session: &str,
    after: Option<&str>,
    bodies: bool,
) -> io::Result<Page> {
    let mut query = json!({
        "limit": PAGE,
        "outline": true,
        "bodies": bodies,
        "maxBytes": transcript::PAGE_BYTES,
        "maxRowBytes": transcript::ROW_BYTES,
    });
    match after {
        Some(after) => query["after"] = json!(after),
        None => query["oldest"] = json!(true),
    }
    let mut result = call(
        client,
        "session.snapshot",
        json!({"params":{"sessionID":session},"query":query}),
    )
    .await?;
    let mut data = member(&mut result, "data")?;
    if field(&data, "session").and_then(id) != Some(session) {
        return Err(invalid());
    }
    let next = text(&data, "after");
    let messages = list(&mut data, "messages")?;
    let rows = list(&mut data, "outline")?
        .iter()
        .map(|row| {
            Some(Row {
                id: text(row, "messageID")?,
                revision: text(row, "revision")?,
                shortened: matches!(field(row, "shortened"), Some(JsonValue::Bool(true))),
            })
        })
        .collect::<Option<Vec<_>>>()
        .ok_or_else(invalid)?;
    let whole = if bodies {
        rows.iter()
            .map(|row| Some(row.id.as_str()))
            .eq(messages.iter().map(|message| id(message)))
    } else {
        messages.is_empty()
    };
    if !whole || (next.is_some() && (rows.is_empty() || next.as_deref() == after)) {
        return Err(invalid());
    }
    Ok(Page {
        session: member(&mut data, "session")?,
        rows,
        messages,
        after: next,
    })
}

/// Puts a message together that is too large for a page. Nothing when it is no longer the one `row`
/// names; the newest message is then read again as it is now.
async fn record(
    client: &impl AsyncFn(&'static str, Value) -> io::Result<Domain>,
    session: &str,
    row: &Row,
    newest: bool,
) -> io::Result<Option<JsonValue>> {
    let mut revision = row.revision.clone();
    'version: for _ in 0..if newest { ATTEMPTS } else { 1 } {
        let mut whole = String::new();
        let mut offset = 0;
        loop {
            let mut result = call(
                client,
                "session.message",
                json!({
                    "params": {"sessionID": session, "messageID": row.id},
                    "query": {"record": true, "offset": offset, "limit": PART},
                }),
            )
            .await?;
            let slice = member(&mut result, "slice")?;
            let found = text(&slice, "revision").ok_or_else(invalid)?;
            if found != revision {
                revision = found;
                continue 'version;
            }
            whole.push_str(&text(&slice, "text").ok_or_else(invalid)?);
            match field(&slice, "next") {
                None => break,
                Some(JsonValue::Number(next)) if *next > offset as f64 => offset = *next as u64,
                Some(_) => return Err(invalid()),
            }
        }
        let message = ycoding_schema::parse_json(&whole).map_err(|_| invalid())?;
        return if id(&message) == Some(row.id.as_str()) {
            Ok(Some(message))
        } else {
            Err(invalid())
        };
    }
    Ok(None)
}

async fn call(
    client: &impl AsyncFn(&'static str, Value) -> io::Result<Domain>,
    operation: &'static str,
    request: Value,
) -> io::Result<JsonValue> {
    let result = client(operation, request).await?;
    to_json(result).map_err(|_| invalid())
}

fn invalid() -> io::Error {
    io::Error::other("The service answered with an unexpected history page")
}

fn field<'a>(value: &'a JsonValue, name: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(fields) => fields.get(&name.into()),
        _ => None,
    }
}

fn text(value: &JsonValue, name: &str) -> Option<String> {
    match field(value, name)? {
        JsonValue::String(text) => text.to_utf8().ok(),
        _ => None,
    }
}

fn id(message: &JsonValue) -> Option<&str> {
    match field(message, "id")? {
        JsonValue::String(id) => id.as_str(),
        _ => None,
    }
}

fn member(value: &mut JsonValue, name: &str) -> io::Result<JsonValue> {
    match value {
        JsonValue::Object(fields) => fields.remove(&name.into()),
        _ => None,
    }
    .ok_or_else(invalid)
}

fn list(value: &mut JsonValue, name: &str) -> io::Result<Vec<JsonValue>> {
    match value {
        JsonValue::Object(fields) => match fields.remove(&name.into()) {
            Some(JsonValue::Array(items)) => Ok(items),
            None => Ok(Vec::new()),
            Some(_) => Err(invalid()),
        },
        _ => Err(invalid()),
    }
}
