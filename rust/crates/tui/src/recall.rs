use crate::{
    terminal::{Hit, Ink, Line},
    wire,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use ycoding_client::{Client, Scope};

#[derive(Default)]
pub(crate) struct Recall {
    cues: BTreeMap<String, Value>,
    pub entries: Vec<Value>,
}

impl Recall {
    pub(crate) fn event(&mut self, event: &Value) {
        let data = &event["data"];
        match event["type"].as_str() {
            Some("session.cue.detected") => {
                if let (Some(id), Some(_)) = (wire::field(data, "cueID"), wire::field(data, "kind"))
                {
                    self.cues.insert(id.to_owned(), data.clone());
                }
            }
            Some("session.recall.recorded") => {
                let (Some(id), Some(key), Some(_), Some(_)) = (
                    wire::field(event, "id"),
                    wire::field(data, "key"),
                    wire::field(data, "trigger"),
                    event["created"].as_u64(),
                ) else {
                    return;
                };
                if !data["items"].is_array()
                    || !data["methods"].is_array()
                    || data["elapsedMs"].as_u64().is_none()
                    || data["injectedTokens"].as_u64().is_none()
                {
                    return;
                }
                let mut value = event.clone();
                if let Some(cue) = wire::field(data, "cueID").and_then(|id| self.cues.get(id)) {
                    value["cue"] = cue.clone();
                }
                if summary(&value).is_none() {
                    return;
                }
                value["type"] = json!("recall");
                value["time"] = json!({"created":event["created"]});
                self.entries.retain(|item| {
                    wire::field(item, "id") != Some(id)
                        && wire::field(&item["data"], "key") != Some(key)
                });
                self.entries.push(value);
                self.entries.sort_by_key(|item| {
                    (
                        item["created"].as_u64().unwrap_or_default(),
                        item["id"].as_str().unwrap_or("").to_owned(),
                    )
                });
            }
            _ => {}
        }
    }
}

pub(crate) fn summary(event: &Value) -> Option<String> {
    let data = &event["data"];
    let items = data["items"].as_array()?;
    let delivered = items
        .iter()
        .filter(|item| {
            matches!(item["stage"].as_str(), Some("injected" | "restored"))
                && matches!(item["kind"].as_str(), Some("memory" | "skill"))
        })
        .collect::<Vec<_>>();
    let outcome = data["outcome"].as_str()?;
    if outcome == "abstained" && !event["cue"].is_object()
        || outcome != "abstained" && delivered.is_empty()
    {
        return None;
    }
    let memories = delivered
        .iter()
        .filter(|item| item["kind"] == "memory")
        .count();
    let skills = delivered
        .iter()
        .filter(|item| item["kind"] == "skill")
        .count();
    let plural =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let title = if outcome == "abstained" {
        "No match".to_owned()
    } else {
        let parts = [
            (memories, "memory", "memories"),
            (skills, "skill", "skills"),
        ]
        .into_iter()
        .filter(|(n, _, _)| *n > 0)
        .map(|(n, a, b)| plural(n, a, b))
        .collect::<Vec<_>>()
        .join(" · ");
        let names = delivered
            .iter()
            .filter(|item| item["kind"] == "memory")
            .chain(delivered.iter().filter(|item| item["kind"] == "skill"))
            .take(3)
            .filter_map(|item| item["id"].as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let more = if delivered.len() > 3 {
            format!(" +{} more", delivered.len() - 3)
        } else {
            String::new()
        };
        let verb = if outcome == "restored" {
            "Restored"
        } else if data["trigger"] == "explicit" {
            "Loaded"
        } else {
            "Recalled"
        };
        format!("{verb} {parts}: {names}{more}")
    };
    let cue = event["cue"]["kind"]
        .as_str()
        .map(|kind| {
            format!(
                " · {kind}{}",
                event["cue"]["subject"]
                    .as_str()
                    .map(|v| format!(" {v}"))
                    .unwrap_or_default()
            )
        })
        .unwrap_or_default();
    let elapsed = data["elapsedMs"].as_u64()?;
    let duration = if elapsed < 1000 {
        format!("{elapsed} ms")
    } else {
        format!("{:.1} s", elapsed as f64 / 1000.0)
    };
    let tokens = data["injectedTokens"].as_u64()?;
    Some(format!(
        "{title}{cue} · {duration} · ~{tokens} {}",
        if tokens == 1 { "token" } else { "tokens" }
    ))
}

pub(crate) fn lines(event: &Value, expanded: bool, withheld: bool) -> Vec<Line> {
    let Some(id) = wire::field(event, "id") else {
        return Vec::new();
    };
    let Some(summary) = summary(event) else {
        return Vec::new();
    };
    let hit = Hit::Toggle {
        message: id.into(),
        part: "recall".into(),
        target: "recall".into(),
    };
    let mut lines = vec![
        Line::new(
            format!(" ↺  {}  {}", if expanded { "-" } else { "+" }, summary),
            Ink::Normal,
        )
        .action(hit),
    ];
    if expanded {
        let data = &event["data"];
        for key in ["trigger", "outcome"] {
            if let Some(text) = data[key].as_str() {
                lines.push(Line::new(format!("        {key} {text}"), Ink::Subdued));
            }
        }
        if let Some(cue) = event["cue"]["kind"].as_str() {
            lines.push(Line::new(
                format!(
                    "        cue {cue}{}",
                    event["cue"]["subject"]
                        .as_str()
                        .map(|s| format!(" · {s}"))
                        .unwrap_or_default()
                ),
                Ink::Subdued,
            ));
        }
        if let Some(methods) = data["methods"].as_array() {
            let methods = methods
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            if !methods.is_empty() {
                lines.push(Line::new(format!("        method {methods}"), Ink::Subdued));
            }
        }
        if data["trigger"] != "explicit"
            && let Some(budget) = data["budgetTokens"].as_u64()
        {
            lines.push(Line::new(
                format!(
                    "        budget {} of {budget} tokens",
                    data["injectedTokens"].as_u64().unwrap_or_default()
                ),
                Ink::Subdued,
            ));
        }
        let items = data["items"].as_array().cloned().unwrap_or_default();
        let delivered =
            |item: &&Value| matches!(item["stage"].as_str(), Some("injected" | "restored"));
        let shown = items
            .iter()
            .filter(delivered)
            .chain(items.iter().filter(|item| {
                withheld && !matches!(item["stage"].as_str(), Some("injected" | "restored"))
            }));
        for item in shown {
            lines.push(Line::new(
                format!(
                    "        {} {} · {}",
                    item["kind"].as_str().unwrap_or(""),
                    item["id"].as_str().unwrap_or(""),
                    item["stage"].as_str().unwrap_or("")
                ),
                Ink::Normal,
            ));
            for key in ["method", "reason", "rejection"] {
                if let Some(text) = item[key].as_str().filter(|text| !text.is_empty()) {
                    lines.push(Line::new(format!("          {key} {text}"), Ink::Subdued));
                }
            }
            if let (Some(source), Some(revision)) = (
                item["source"]["id"].as_str(),
                item["source"]["revision"].as_str(),
            ) {
                lines.push(Line::new(
                    format!("          source {source} @ {revision}"),
                    Ink::Subdued,
                ));
            }
            for key in ["type", "trust", "freshness", "lifecycle"] {
                if let Some(text) = item["okf"][key].as_str() {
                    lines.push(Line::new(format!("          {key} {text}"), Ink::Subdued));
                }
            }
            if let Some(tokens) = item["tokens"].as_u64() {
                lines.push(Line::new(
                    format!("          tokens ~{tokens}"),
                    Ink::Subdued,
                ));
            }
        }
        let omitted = items
            .iter()
            .filter(|item| !matches!(item["stage"].as_str(), Some("injected" | "restored")))
            .count();
        if omitted > 0 {
            let selected = items
                .iter()
                .filter(|item| {
                    matches!(
                        item["stage"].as_str(),
                        Some("selected" | "injected" | "restored")
                    )
                })
                .count();
            let count = items.len() - omitted;
            lines.push(Line::new(format!("        {} {omitted} not injected · {} candidates · {selected} selected · {count} injected",if withheld {"-"}else{"+"},items.len()),Ink::Subdued).action(Hit::Toggle{message:id.into(),part:"recall-withheld".into(),target:"recall".into()}));
        }
    }
    lines
}

pub(crate) async fn load(client: &Client, id: &str) -> std::io::Result<Recall> {
    let mut stream = client
        .subscribe(
            "session.log",
            Scope::Session(id.into()),
            wire::encode(json!({"params":{"sessionID":id},"query":{"follow":false}})),
        )
        .await
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    let mut recall = Recall::default();
    while let Some(event) = stream
        .next()
        .await
        .map_err(|error| std::io::Error::other(error.to_string()))?
    {
        recall.event(&wire::decode(event)?);
    }
    Ok(recall)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn recalled_items_render_summary_and_hide_empty_recall() {
        let event = json!({"id":"evt_recall","type":"session.recall.recorded","created":1000,"data":{"key":"key","trigger":"prompt","outcome":"injected","items":[{"kind":"memory","id":"guide","stage":"injected"},{"kind":"skill","id":"testing","stage":"injected"}],"elapsedMs":25,"injectedTokens":35}});
        assert_eq!(
            summary(&event).as_deref(),
            Some("Recalled 1 memory · 1 skill: guide, testing · 25 ms · ~35 tokens")
        );
        let empty =
            json!({"type":"session.recall.recorded","data":{"outcome":"abstained","items":[]}});
        assert!(summary(&empty).is_none());
    }
}
