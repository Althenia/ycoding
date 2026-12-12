use serde_json::{Value, json};
use std::collections::VecDeque;

pub const HISTORY_LIMIT: usize = 20_000;

/// Reads a Session's Recall receipts, and its lifecycle rows when asked, through the paged `session.log.read` operation. Rows keep Session sequence order.
pub async fn read_history(
    client: &crate::Client,
    session: &str,
    lifecycle: bool,
) -> Result<Vec<Value>, crate::Error> {
    let mut rows = Vec::new();
    let mut after = None::<u64>;
    loop {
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
        let page =
            serde_json::from_str::<Value>(&ycoding_schema::stringify_json(&crate::to_json(page)?))
                .map_err(|_| crate::Error::Domain("invalid Recall history response"))?;
        let data = &page["data"];
        let items = data["items"]
            .as_array()
            .ok_or(crate::Error::Domain("Recall history response has no items"))?;
        if rows.len() + items.len() > HISTORY_LIMIT {
            return Err(crate::Error::Domain(
                "Recall history exceeds the client limit",
            ));
        }
        rows.extend(items.iter().cloned());
        let Some(next) = data["next"].as_u64() else {
            return Ok(rows);
        };
        if after.is_some_and(|after| next <= after) {
            return Err(crate::Error::Domain(
                "Recall history cursor did not advance",
            ));
        }
        after = Some(next);
    }
}

#[derive(Default)]
pub struct Recall {
    cues: VecDeque<(String, Value)>,
    pub entries: Vec<Value>,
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
                let (Some(id), Some(key), Some(_), Some(created)) = (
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
                if summary(&value).is_none() {
                    return;
                }
                value["type"] = json!("recall");
                value["time"] = json!({"created":event["created"]});
                self.entries.retain(|item| {
                    text(item, "id") != Some(id) && text(&item["data"], "key") != Some(key)
                });
                let position = self.entries.partition_point(|item| {
                    item["created"]
                        .as_f64()
                        .unwrap_or_default()
                        .total_cmp(&created)
                        .then_with(|| text(item, "id").cmp(&Some(id)))
                        .is_lt()
                });
                self.entries.insert(position, value);
            }
            _ => {}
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

pub fn summary(event: &Value) -> Option<Summary> {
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
    if !matches!(outcome, "injected" | "restored" | "abstained")
        || (outcome == "abstained" && !event["cue"].is_object())
        || (outcome != "abstained" && shown.is_empty())
    {
        return None;
    }
    let title = if explicit_reuse(data, &items) {
        "Already present".to_owned()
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
            format!(
                " · {kind}{}",
                text(&event["cue"], "subject")
                    .map(|subject| format!(" {subject}"))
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
    if let Some(reason) = text(item, "reason") {
        row(rows, "reason", reason);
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
            [Some(kind), text(&event["cue"], "subject")]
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
