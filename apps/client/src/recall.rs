use serde_json::{Value, json};
use std::collections::{HashSet, VecDeque};

pub const HISTORY_LIMIT: usize = 20_000;

/// The newest rows of each kind, in Session sequence order.
pub struct History {
    pub rows: Vec<Value>,
    /// Older Recall rows exceeded `HISTORY_LIMIT` and were left out.
    pub older_left_out: bool,
    /// A later page failed, so rows after it are missing.
    pub incomplete: bool,
    /// The log position these rows were read through.
    pub watermark: Option<u64>,
}

const NEWEST_SPAN: u64 = 512;

/// Reads a Session's Recall receipts, and its lifecycle rows when asked, through the paged `session.log.read` operation. After the first page the newest rows are read first, so a failed page loses older rows before newer ones. Rows keep Session sequence order and each kind keeps its newest `HISTORY_LIMIT` rows.
pub async fn read_history(
    client: &crate::Client,
    session: &str,
    lifecycle: bool,
) -> Result<History, crate::Error> {
    let first = read_page(client, session, lifecycle, None).await?;
    let watermark = first.watermark;
    let mut rows = first.items;
    let mut incomplete = false;
    let mut stopped = false;
    if let Some(covered) = first.next {
        let end = first.watermark.unwrap_or(u64::MAX);
        let (mut high, mut span) = (end, NEWEST_SPAN);
        let mut receipts = rows.iter().filter(|row| is_receipt(row)).count();
        let mut others = rows.len() - receipts;
        while high > covered {
            if receipts >= HISTORY_LIMIT && (!lifecycle || others >= HISTORY_LIMIT) {
                stopped = true;
                break;
            }
            let low = if high == u64::MAX {
                covered
            } else {
                covered.max(high.saturating_sub(span))
            };
            let through = (high < end).then_some(high);
            let (window, complete, _) = read_window(client, session, lifecycle, low, through).await;
            let added = window.iter().filter(|row| is_receipt(row)).count();
            receipts += added;
            others += window.len() - added;
            rows.extend(window);
            if !complete {
                incomplete = true;
                break;
            }
            high = low;
            span = (span * 2).min(HISTORY_LIMIT as u64);
        }
    }
    rows.sort_by_key(sequence);
    let watermark = watermark.map(|at| rows.last().map_or(at, |row| at.max(sequence(row))));
    let (mut receipts, mut others, mut older_left_out) = (0, 0, stopped);
    let mut kept = Vec::with_capacity(rows.len().min(2 * HISTORY_LIMIT));
    for row in rows.into_iter().rev() {
        let receipt = is_receipt(&row);
        let count = if receipt { &mut receipts } else { &mut others };
        if *count == HISTORY_LIMIT {
            older_left_out |= receipt;
            continue;
        }
        *count += 1;
        kept.push(row);
    }
    kept.reverse();
    Ok(History {
        rows: kept,
        older_left_out,
        incomplete,
        watermark,
    })
}

/// The rows at the end of the log, read ahead of the whole history so the latest receipts can be shown first.
pub async fn read_newest(
    client: &crate::Client,
    session: &str,
    lifecycle: bool,
) -> Result<Vec<Value>, crate::Error> {
    let first = read_page(client, session, lifecycle, None).await?;
    let (Some(covered), Some(end)) = (first.next, first.watermark) else {
        return Ok(first.items);
    };
    let low = covered.max(end.saturating_sub(NEWEST_SPAN));
    Ok(read_window(client, session, lifecycle, low, None).await.0)
}

pub async fn read_since(
    client: &crate::Client,
    session: &str,
    lifecycle: bool,
    after: u64,
) -> Result<History, crate::Error> {
    let (rows, complete, watermark) = read_window(client, session, lifecycle, after, None).await;
    if !complete {
        return Err(crate::Error::Domain("Recall history could not be read"));
    }
    let through = rows
        .iter()
        .map(sequence)
        .chain(watermark)
        .fold(after, u64::max);
    Ok(History {
        rows,
        older_left_out: false,
        incomplete: false,
        watermark: Some(through),
    })
}

fn is_receipt(row: &Value) -> bool {
    matches!(
        text(row, "type"),
        Some("session.cue.detected" | "session.recall.recorded")
    )
}

fn sequence(row: &Value) -> u64 {
    row["durable"]["seq"].as_u64().unwrap_or_default()
}

async fn read_window(
    client: &crate::Client,
    session: &str,
    lifecycle: bool,
    mut after: u64,
    through: Option<u64>,
) -> (Vec<Value>, bool, Option<u64>) {
    let mut rows = Vec::new();
    loop {
        let Ok(page) = read_page(client, session, lifecycle, Some(after)).await else {
            return (rows, false, None);
        };
        rows.extend(
            page.items
                .into_iter()
                .filter(|row| through.is_none_or(|through| sequence(row) <= through)),
        );
        match page.next {
            Some(next) if through.is_some_and(|through| next >= through) => {
                return (rows, true, page.watermark);
            }
            Some(next) if next > after => after = next,
            Some(_) => return (rows, false, None),
            None => return (rows, true, page.watermark),
        }
    }
}

struct Page {
    items: Vec<Value>,
    next: Option<u64>,
    watermark: Option<u64>,
}

async fn read_page(
    client: &crate::Client,
    session: &str,
    lifecycle: bool,
    after: Option<u64>,
) -> Result<Page, crate::Error> {
    let mut query = json!({"recall": true, "lifecycle": lifecycle});
    if let Some(after) = after {
        query["after"] = json!(after);
    }
    let request = json!({"params": {"sessionID": session}, "query": query});
    let request = ycoding_schema::parse_json(&request.to_string())
        .map_err(|_| crate::Error::Domain("invalid Recall history request"))?;
    let page = client
        .call(
            "session.log.read",
            crate::Scope::Session(session.into()),
            crate::from_json(request),
        )
        .await?;
    let mut page =
        serde_json::from_str::<Value>(&ycoding_schema::stringify_json(&crate::to_json(page)?))
            .map_err(|_| crate::Error::Domain("invalid Recall history response"))?;
    let next = page["data"]["next"].as_u64();
    let watermark = page["data"]["watermark"].as_u64();
    match page["data"]["items"].take() {
        Value::Array(items) => Ok(Page {
            items,
            next,
            watermark,
        }),
        _ => Err(crate::Error::Domain("Recall history response has no items")),
    }
}

#[derive(Default)]
pub struct Recall {
    cues: VecDeque<(String, Value)>,
    keys: HashSet<String>,
    pub entries: Vec<Value>,
    pub older_left_out: bool,
    pub incomplete: bool,
    pub finished: bool,
    revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    pub title: String,
    pub meta: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Detail {
    pub label: String,
    pub value: String,
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str().filter(|value| !value.is_empty())
}

fn count(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .filter(|value| value.is_finite() && *value >= 0.0)
}

fn number(value: f64) -> String {
    value.to_string()
}

fn escape(value: &str) -> String {
    value
        .chars()
        .map(|ch| match ch {
            '\u{0000}'..='\u{001f}'
            | '\u{007f}'..='\u{009f}'
            | '\u{061c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => format!("\\u{:04x}", ch as u32),
            _ => ch.to_string(),
        })
        .collect()
}

fn valid_item(item: &Value) -> bool {
    matches!(text(item, "kind"), Some("memory" | "skill"))
        && text(item, "id").is_some()
        && matches!(
            text(item, "stage"),
            Some("candidate" | "rejected" | "selected" | "injected" | "restored")
        )
        && matches!(
            text(item, "method"),
            Some("explicit" | "cue" | "exact" | "bm25" | "semantic" | "rrf")
        )
        && text(&item["source"], "id").is_some()
        && text(&item["source"], "revision").is_some()
}

fn delivered(item: &Value) -> bool {
    matches!(text(item, "stage"), Some("injected" | "restored"))
}

impl Recall {
    pub fn event(&mut self, event: &Value) {
        let data = &event["data"];
        match text(event, "type") {
            Some("session.cue.detected") => {
                if let (Some(id), Some(_)) = (text(data, "cueID"), text(data, "kind")) {
                    self.cues.retain(|(existing, _)| existing != id);
                    if self.cues.len() >= 256 {
                        self.cues.pop_front();
                    }
                    self.cues.push_back((id.to_owned(), data.clone()));
                }
            }
            Some("session.recall.recorded") => {
                let (Some(_), Some(_), Some(_), Some(created)) = (
                    text(event, "id"),
                    text(data, "key"),
                    text(data, "trigger"),
                    event["created"].as_f64(),
                ) else {
                    return;
                };
                if !created.is_finite()
                    || !matches!(
                        text(data, "outcome"),
                        Some("injected" | "abstained" | "restored")
                    )
                    || !data["methods"].is_array()
                    || count(&data["elapsedMs"]).is_none()
                    || count(&data["injectedTokens"]).is_none()
                {
                    return;
                }
                let Some(items) = data["items"].as_array() else {
                    return;
                };
                let mut value = event.clone();
                if let Some(object) = value.as_object_mut() {
                    object.remove("cue");
                }
                value["data"]["items"] = Value::Array(
                    items
                        .iter()
                        .filter(|item| valid_item(item))
                        .cloned()
                        .collect(),
                );
                if let Some((_, cue)) =
                    text(data, "cueID").and_then(|id| self.cues.iter().find(|(key, _)| key == id))
                {
                    value["cue"] = cue.clone();
                }
                if listed(&value).is_none() {
                    return;
                }
                value["type"] = json!("recall");
                value["time"] = json!({"created":event["created"]});
                self.place(value);
            }
            _ => {}
        }
    }

    /// Keeps receipts another load already holds, so a reload never drops a live row or its cue.
    pub fn adopt(&mut self, previous: Vec<Value>) {
        for value in previous {
            self.place(value);
        }
    }

    pub fn with_gaps(older_left_out: bool, incomplete: bool) -> Self {
        Self {
            older_left_out,
            incomplete,
            finished: true,
            ..Self::default()
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn place(&mut self, mut value: Value) {
        self.revision += 1;
        let id = text(&value, "id").unwrap_or_default().to_owned();
        let key = text(&value["data"], "key").unwrap_or_default().to_owned();
        let created = value["created"].as_f64().unwrap_or_default();
        let slot = |entries: &[Value]| {
            entries.binary_search_by(|item| {
                item["created"]
                    .as_f64()
                    .unwrap_or_default()
                    .total_cmp(&created)
                    .then_with(|| text(item, "id").unwrap_or_default().cmp(&id))
            })
        };
        match slot(&self.entries) {
            Ok(at) => {
                if value.get("cue").is_none()
                    && let Some(cue) = self.entries[at].get("cue")
                {
                    value["cue"] = cue.clone();
                }
                self.entries[at] = value;
            }
            Err(mut at) => {
                if !self.keys.insert(key.clone()) {
                    self.entries.retain(|item| {
                        text(item, "id") != Some(&id) && text(&item["data"], "key") != Some(&key)
                    });
                    at = slot(&self.entries).unwrap_or_else(|at| at);
                }
                self.entries.insert(at, value);
                if self.entries.len() > HISTORY_LIMIT {
                    self.older_left_out = true;
                    let dropped = self.entries.remove(0);
                    if let Some(key) = text(&dropped["data"], "key") {
                        self.keys.remove(key);
                    }
                }
            }
        }
    }
}

fn plural(amount: usize, singular: &str, many: &str) -> String {
    format!("{amount} {}", if amount == 1 { singular } else { many })
}

fn explicit_reuse(data: &Value, items: &[&Value]) -> bool {
    text(data, "outcome") == Some("abstained")
        && text(data, "trigger") == Some("explicit")
        && !items.is_empty()
        && items.iter().all(|item| {
            text(item, "kind") == Some("skill") && text(item, "rejection") == Some("duplicate")
        })
}

fn cue_name(kind: &str) -> &str {
    match kind {
        "tool_error" => "tool error",
        "path" => "file path",
        other => other,
    }
}

fn reason_name(reason: &str) -> &str {
    match reason {
        "tool-error" => "tool error",
        "path" => "file path",
        other => other,
    }
}

fn nothing_shown(abstention: Option<&str>) -> &'static str {
    match abstention {
        Some("denied") => "no permission",
        Some("below_threshold") => "too little evidence",
        Some("out_of_budget") => "no space",
        Some("explicit_unavailable") => "the requested item is unavailable",
        Some("offline") => "offline",
        _ => "no hit",
    }
}

pub fn summary(event: &Value) -> Option<Summary> {
    build(event, false)
}

pub fn listed(event: &Value) -> Option<Summary> {
    build(event, true)
}

fn build(event: &Value, recall_view: bool) -> Option<Summary> {
    let data = &event["data"];
    let items = data["items"]
        .as_array()?
        .iter()
        .filter(|item| valid_item(item))
        .collect::<Vec<_>>();
    let shown = items
        .iter()
        .copied()
        .filter(|item| delivered(item))
        .collect::<Vec<_>>();
    let outcome = text(data, "outcome")?;
    let uncued = outcome == "abstained" && !event["cue"].is_object();
    if !matches!(outcome, "injected" | "restored" | "abstained")
        || (uncued && !(recall_view && data.get("cueID").is_none()))
        || (outcome != "abstained" && shown.is_empty())
    {
        return None;
    }
    let title = if explicit_reuse(data, &items) {
        "Already present".to_owned()
    } else if uncued {
        format!("Nothing shown: {}", nothing_shown(text(data, "abstention")))
    } else if outcome == "abstained" {
        match text(data, "abstention") {
            Some(reason) if reason != "no_match" => {
                format!("No match ({})", reason.replace('_', " "))
            }
            _ => "No match".to_owned(),
        }
    } else {
        let memories = shown
            .iter()
            .filter(|item| text(item, "kind") == Some("memory"))
            .count();
        let skills = shown.len() - memories;
        let mut parts = Vec::new();
        if memories > 0 {
            parts.push(plural(memories, "memory", "memories"));
        }
        if skills > 0 {
            parts.push(plural(skills, "skill", "skills"));
        }
        let names = shown
            .iter()
            .filter(|item| text(item, "kind") == Some("memory"))
            .chain(
                shown
                    .iter()
                    .filter(|item| text(item, "kind") == Some("skill")),
            )
            .take(3)
            .filter_map(|item| text(item, "id"))
            .collect::<Vec<_>>()
            .join(", ");
        let more = if shown.len() > 3 {
            format!(" +{} more", shown.len() - 3)
        } else {
            String::new()
        };
        let verb = if outcome == "restored" {
            "Restored"
        } else if text(data, "trigger") == Some("explicit") {
            "Loaded"
        } else {
            "Recalled"
        };
        format!("{verb} {}: {names}{more}", parts.join(" · "))
    };
    let cue = text(&event["cue"], "kind")
        .map(|kind| {
            let joined = if kind == "tool_error" { " in " } else { " " };
            format!(
                " · {}{}",
                cue_name(kind),
                text(&event["cue"], "subject")
                    .map(|subject| format!("{joined}{subject}"))
                    .unwrap_or_default()
            )
        })
        .unwrap_or_default();
    let elapsed = count(&data["elapsedMs"])?;
    let duration = if elapsed < 1000.0 {
        format!("{} ms", number(elapsed.round()))
    } else {
        let seconds = elapsed / 1000.0;
        if seconds.fract() == 0.25 {
            format!("{:.0}.3 s", seconds.trunc())
        } else {
            format!("{seconds:.1} s")
        }
    };
    let tokens = count(&data["injectedTokens"])?;
    Some(Summary {
        title: escape(&format!("{title}{cue}")),
        meta: format!(
            "{duration} · ~{} {}",
            number(tokens),
            if tokens == 1.0 { "token" } else { "tokens" }
        ),
    })
}

fn row(rows: &mut Vec<Detail>, label: &str, value: impl AsRef<str>) {
    rows.push(Detail {
        label: label.to_owned(),
        value: escape(value.as_ref()),
    });
}

fn item_details(rows: &mut Vec<Detail>, item: &Value, withheld: bool) {
    row(
        rows,
        "",
        format!(
            "{} {}",
            text(item, "kind").unwrap_or_default(),
            text(item, "id").unwrap_or_default()
        ),
    );
    if withheld {
        let outcome = if text(item, "kind") == Some("skill")
            && text(item, "rejection") == Some("duplicate")
        {
            "already present".to_owned()
        } else {
            [
                text(item, "stage").map(str::to_owned),
                text(item, "rejection").map(|value| value.replace('_', " ")),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ")
        };
        row(rows, "outcome", outcome);
    }
    if let Some(method) = text(item, "method") {
        row(rows, "method", method);
    }
    let scores = &item["scores"];
    let mut relevance = Vec::new();
    for key in ["bm25", "semantic", "rrf"] {
        if let Some(value) = scores[key].as_f64().filter(|value| value.is_finite()) {
            relevance.push(format!("{key} {}", number(value)));
        }
    }
    if let Some(rank) = count(&scores["rank"]) {
        relevance.push(format!("rank {}", number(rank + 1.0)));
    }
    if !relevance.is_empty() {
        row(rows, "relevance", relevance.join(" · "));
    }
    let ranks = [
        ("exact", "exactRank"),
        ("bm25", "bm25Rank"),
        ("semantic", "semanticRank"),
    ]
    .into_iter()
    .filter_map(|(name, key)| {
        scores[key]
            .as_u64()
            .filter(|rank| *rank > 0)
            .map(|n| format!("{name} {n}"))
    })
    .collect::<Vec<_>>();
    if !ranks.is_empty() {
        row(rows, "source ranks", ranks.join(" · "));
    }
    if let Some(decision) = text(scores, "decision") {
        row(rows, "decision", decision.replace('_', " "));
    }
    if let (Some(start), Some(end)) = (scores["startByte"].as_u64(), scores["endByte"].as_u64())
        && start < end
    {
        row(rows, "passage", format!("bytes {start}..{end}"));
    }
    for key in ["chunk", "digest"] {
        if let Some(value) = text(scores, key).filter(|v| {
            v.len() == 64
                && v.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        }) {
            row(rows, key, value);
        }
    }
    if let Some(reason) = text(item, "reason") {
        row(rows, "reason", reason_name(reason));
    }
    if let (Some(id), Some(revision)) = (
        text(&item["source"], "id"),
        text(&item["source"], "revision"),
    ) {
        row(rows, "source", format!("{id} @ {revision}"));
    }
    let okf = &item["okf"];
    if ["type", "trust", "freshness", "lifecycle"]
        .iter()
        .all(|key| text(okf, key).is_some())
    {
        for key in ["type", "trust", "freshness", "lifecycle"] {
            if let Some(value) = text(okf, key) {
                row(rows, key, value);
            }
        }
    }
    if let Some(tokens) = count(&item["tokens"]) {
        row(rows, "tokens", format!("~{}", number(tokens)));
    }
}

pub fn details(event: &Value, withheld: bool) -> Vec<Detail> {
    let data = &event["data"];
    let items = data["items"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter(|item| valid_item(item))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut rows = Vec::new();
    if explicit_reuse(data, &items) {
        row(&mut rows, "outcome", "already present");
    } else if text(data, "outcome") == Some("abstained") {
        row(
            &mut rows,
            "outcome",
            [Some("no match"), text(data, "abstention")]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · "),
        );
    }
    if let Some(trigger) = text(data, "trigger") {
        row(&mut rows, "trigger", trigger);
    }
    if let Some(kind) = text(&event["cue"], "kind") {
        row(
            &mut rows,
            "cue",
            [Some(cue_name(kind)), text(&event["cue"], "subject")]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · "),
        );
    }
    if let Some(methods) = data["methods"].as_array() {
        let methods = methods
            .iter()
            .filter_map(Value::as_str)
            .filter(|method| {
                matches!(
                    *method,
                    "explicit" | "cue" | "exact" | "bm25" | "semantic" | "rrf"
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        if !methods.is_empty() {
            row(&mut rows, "method", methods);
        }
    }
    if text(data, "trigger") != Some("explicit")
        && let (Some(tokens), Some(budget)) =
            (count(&data["injectedTokens"]), count(&data["budgetTokens"]))
    {
        row(
            &mut rows,
            "budget",
            format!("{} of {} tokens", number(tokens), number(budget)),
        );
    }
    for item in items.iter().copied().filter(|item| delivered(item)) {
        item_details(&mut rows, item, false);
    }
    let hidden = items
        .iter()
        .copied()
        .filter(|item| !delivered(item))
        .collect::<Vec<_>>();
    if !hidden.is_empty() {
        let selected = items
            .iter()
            .filter(|item| {
                matches!(
                    text(item, "stage"),
                    Some("selected" | "injected" | "restored")
                )
            })
            .count();
        row(
            &mut rows,
            "withheld",
            format!(
                "{} not injected · {} candidates · {selected} selected · {} injected",
                hidden.len(),
                items.len(),
                items.len() - hidden.len()
            ),
        );
        if withheld {
            for item in hidden {
                item_details(&mut rows, item, true);
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn recorded(id: &str, key: &str, created: u64) -> Value {
        json!({"type":"session.recall.recorded","id":id,"created":created,"data":{
            "key":key,"trigger":"cue","cueID":"cue1","outcome":"injected",
            "methods":["semantic"],"elapsedMs":1250,"injectedTokens":1,"budgetTokens":100,
            "items":[
                {"kind":"memory","id":"guide","stage":"injected","method":"semantic","reason":"relevant","source":{"id":"docs","revision":"r1"},"scores":{"semantic":0.8,"rank":0},"okf":{"type":"fact","trust":"trusted","freshness":"fresh","lifecycle":"active"},"tokens":1},
                {"kind":"skill","id":"testing","stage":"rejected","method":"cue","reason":"repeated","rejection":"duplicate","source":{"id":"skills","revision":"r2"}}
            ]
        }})
    }

    #[test]
    fn replay_orders_deduplicates_and_binds_cues() {
        let mut recall = Recall::default();
        recall.event(&json!({"type":"session.cue.detected","data":{"cueID":"cue1","kind":"command","subject":"cargo build"}}));
        recall.event(&recorded("b", "second", 20));
        recall.event(&recorded("a", "first", 10));
        recall.event(&recorded("c", "second", 20));
        recall.event(&recorded("c", "second", 20));
        recall.event(&recorded("d", "third", 20));
        recall.event(&recorded("b", "fourth", 20));
        let mut invalid = recorded("d", "invalid", 1);
        invalid["data"]["items"] = json!([]);
        recall.event(&invalid);
        assert_eq!(
            recall
                .entries
                .iter()
                .map(|entry| entry["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["a", "b", "c", "d"]
        );
        assert_eq!(recall.entries[0]["cue"]["kind"], "command");
    }

    #[test]
    fn collapsed_summary_matches_bun_wording() {
        let mut event = recorded("a", "first", 10);
        event["cue"] = json!({"kind":"command","subject":"cargo build"});
        let text = summary(&event).unwrap();
        assert_eq!(text.title, "Recalled 1 memory: guide · command cargo build");
        assert_eq!(text.meta, "1.3 s · ~1 token");
        event["data"]["outcome"] = json!("abstained");
        event["data"]["abstention"] = json!("out_of_budget");
        assert_eq!(
            summary(&event).unwrap().title,
            "No match (out of budget) · command cargo build"
        );
        event["cue"] = Value::Null;
        assert!(summary(&event).is_none());
    }

    #[test]
    fn elapsed_time_rounding_matches_the_bun_client() {
        let mut event = recorded("a", "first", 10);
        for (elapsed, expected) in [
            (999, "999 ms"),
            (1150, "1.1 s"),
            (1250, "1.3 s"),
            (9950, "9.9 s"),
        ] {
            event["data"]["elapsedMs"] = json!(elapsed);
            assert_eq!(
                summary(&event).unwrap().meta,
                format!("{expected} · ~1 token")
            );
        }
    }

    #[test]
    fn details_show_provenance_relevance_and_withheld_counts() {
        let mut event = recorded("a", "first", 10);
        event["cue"] = json!({"kind":"command","subject":"cargo build"});
        let hidden = details(&event, false);
        let contains = |rows: &[Detail], label: &str, value: &str| {
            rows.iter()
                .any(|row| row.label == label && row.value == value)
        };
        assert!(contains(&hidden, "cue", "command · cargo build"));
        assert!(contains(&hidden, "relevance", "semantic 0.8 · rank 1"));
        assert!(contains(&hidden, "source", "docs @ r1"));
        assert!(contains(&hidden, "trust", "trusted"));
        assert!(contains(
            &hidden,
            "withheld",
            "1 not injected · 2 candidates · 1 selected · 1 injected"
        ));
        assert!(!contains(&hidden, "", "skill testing"));
        let shown = details(&event, true);
        assert!(contains(&shown, "", "skill testing"));
        assert!(contains(&shown, "outcome", "already present"));
    }

    #[test]
    fn detail_uses_recorded_source_ranks_and_the_original_byte_range() {
        let mut event = recorded("a", "first", 10);
        let chunk = "e".repeat(64);
        let digest = "a".repeat(64);
        event["data"]["items"][0]["scores"] = json!({"rank":0,"semantic":0.8,"semanticRank":3,"chunk":chunk,"digest":digest,"startByte":24,"endByte":79,"decision":"semantic"});
        let details = details(&event, false);
        for (label, expected) in [
            ("source ranks", "semantic 3"),
            ("passage", "bytes 24..79"),
            ("chunk", &chunk),
            ("digest", &digest),
            ("decision", "semantic"),
        ] {
            assert!(
                details
                    .iter()
                    .any(|row| row.label == label && row.value == expected),
                "{label}"
            );
        }
    }

    #[test]
    fn invalid_items_and_unbound_cues_cannot_create_visible_entries() {
        let mut recall = Recall::default();
        let mut event = recorded("a", "first", 10);
        event["cue"] = json!({"kind":"forged"});
        event["data"]["outcome"] = json!("abstained");
        recall.event(&event);
        assert!(recall.entries.is_empty());
        recall.event(
            &json!({"type":"session.cue.detected","data":{"cueID":"cue1","kind":"command"}}),
        );
        event["data"]["trigger"] = json!("explicit");
        event["data"]["items"].as_array_mut().unwrap().remove(0);
        recall.event(&event);
        assert_eq!(
            summary(&recall.entries[0]).unwrap().title,
            "Already present · command"
        );
        let mut bad = recorded("b", "invalid", 20);
        bad["data"]["items"][0]["source"]["revision"] = json!("");
        recall.event(&bad);
        assert_eq!(recall.entries.len(), 1);
    }

    #[test]
    fn an_abstention_without_a_cue_is_listed_in_the_recall_view_only() {
        let mut recall = Recall::default();
        for (id, abstention, expected) in [
            ("denied", "denied", "Nothing shown: no permission"),
            (
                "weak",
                "below_threshold",
                "Nothing shown: too little evidence",
            ),
            ("missed", "no_match", "Nothing shown: no hit"),
            ("full", "out_of_budget", "Nothing shown: no space"),
        ] {
            recall.event(&json!({"type":"session.recall.recorded","id":id,"created":1,"data":{
                "key":id,"trigger":"prompt","methods":[],"outcome":"abstained","abstention":abstention,
                "items":[],"elapsedMs":2,"injectedTokens":0}}));
            let entry = recall
                .entries
                .iter()
                .find(|entry| entry["id"] == id)
                .unwrap();
            assert_eq!(listed(entry).unwrap().title, expected);
            assert!(summary(entry).is_none());
        }
    }

    #[test]
    fn display_text_escapes_controls_and_keeps_restored_names_ordered() {
        let mut event = recorded("a", "first", 10);
        event["data"]["outcome"] = json!("restored");
        event["data"]["items"][0]["id"] = json!("guide\nnext");
        event["data"]["items"][1]["stage"] = json!("restored");
        assert_eq!(
            summary(&event).unwrap().title,
            "Restored 1 memory · 1 skill: guide\\u000anext, testing"
        );
        assert!(
            details(&event, false)
                .iter()
                .any(|detail| detail.label.is_empty() && detail.value == "memory guide\\u000anext")
        );
    }
}
