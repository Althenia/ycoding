use super::{Act, Block, Cursor, buttons, item, safe};
use crate::{palette::Command, session::App, wire::field};
use serde_json::Value;

pub(super) fn goal(app: &App) -> Vec<Block> {
    let goal = &app.autonomy["goal"];
    let text = field(goal, "text").filter(|text| !text.trim().is_empty());
    let state = match field(goal, "status") {
        _ if app.autonomy.is_null() => "not reported",
        Some("active") => "IN PROGRESS",
        Some("completed") => "COMPLETED",
        Some("stopped") => "STOPPED",
        Some("exhausted") => "EXHAUSTED",
        _ => "NO GOAL",
    };
    let mut blocks = vec![
        Block::Head(state.into()),
        Block::Text(text.map_or_else(|| "No goal set.".into(), safe)),
        Block::Gap,
    ];
    let primary = match field(goal, "status") {
        Some("active") => "Update goal",
        _ if text.is_some() => "Resume goal",
        _ => "Set goal",
    };
    blocks.push(buttons([
        (primary, Act::EditGoal),
        ("Clear", Act::Run(Command::GoalStop)),
    ]));
    blocks.push(Block::Soft(
        "The agent marks a goal complete after it verifies the result.".into(),
    ));
    blocks
}

pub(super) fn profile(app: &App) -> Vec<Block> {
    let model = &app.transcript.info["model"];
    let value = |key: &str| field(model, key).map_or_else(|| "not reported".into(), safe);
    let selected = field(model, "providerID")
        .zip(field(model, "id"))
        .map(|(provider, id)| format!("{}/{}", safe(provider), safe(id)));
    let mut blocks = vec![
        item("Profile", value("profile"), Act::Run(Command::Models)),
        item("Reasoning", value("variant"), Act::Run(Command::Variants)),
        item("Speed", "not reported", Act::Run(Command::Variants)),
        Block::Gap,
        item("Search models", "", Act::Run(Command::Models)),
    ];
    blocks.push(Block::Item {
        title: "Auto".into(),
        detail: "The agent's or the default model".into(),
        mark: selected.is_none(),
        act: Act::Run(Command::Models),
    });
    let mut providers: Vec<&str> = Vec::new();
    for entry in &app.models {
        if let Some(provider) = field(entry, "providerID")
            && !providers.contains(&provider)
        {
            providers.push(provider);
        }
    }
    for provider in providers {
        let current = field(model, "providerID") == Some(provider);
        blocks.push(Block::Item {
            title: safe(provider),
            detail: current
                .then(|| selected.clone())
                .flatten()
                .unwrap_or_default(),
            mark: current,
            act: Act::Run(Command::Models),
        });
    }
    blocks
}

fn output(part: &Value) -> String {
    let state = &part["state"];
    let content = state["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| field(item, "text"))
        .collect::<Vec<_>>()
        .join("\n");
    if content.is_empty() {
        field(state, "output")
            .or_else(|| field(&state["error"], "message"))
            .unwrap_or_default()
            .to_owned()
    } else {
        content
    }
}

pub(super) fn tool_details(app: &App, cursor: &Cursor) -> Vec<Block> {
    let tools: Vec<(&Value, &Value)> = app
        .transcript
        .messages
        .iter()
        .rev()
        .flat_map(|message| {
            message["content"]
                .as_array()
                .into_iter()
                .flatten()
                .rev()
                .filter(|part| part["type"] == "tool")
                .map(move |part| (message, part))
        })
        .collect();
    let at = cursor.tab.min(tools.len().saturating_sub(1));
    let Some(&(message, part)) = tools.get(at) else {
        return vec![Block::Soft("No tool calls in the loaded history.".into())];
    };
    let state = &part["state"];
    let duration = part["time"]["completed"]
        .as_u64()
        .or_else(|| message["time"]["completed"].as_u64())
        .zip(part["time"]["created"].as_u64())
        .map_or_else(
            || "duration not reported".into(),
            |(end, start)| format!("{} ms", end.saturating_sub(start)),
        );
    let text = output(part);
    let mut blocks = vec![
        Block::Head(safe(field(part, "name").unwrap_or("tool"))),
        Block::Soft(format!(
            "{} · {duration}",
            safe(field(state, "status").unwrap_or("status not reported"))
        )),
        Block::Gap,
    ];
    if let Some(command) = field(&state["input"], "command") {
        blocks.push(Block::Text(format!("$ {}", safe(command))));
    } else if !state["input"].is_null() {
        blocks.push(Block::Text(safe(&state["input"].to_string())));
    }
    blocks.extend(
        text.lines()
            .map(|line| Block::Text(crate::terminal::safe(line))),
    );
    blocks.push(Block::Gap);
    let mut entries = vec![
        ("Copy output".to_owned(), Act::Copy(text)),
        ("Open shell output".to_owned(), Act::Run(Command::Shells)),
    ];
    if at + 1 < tools.len() {
        entries.push(("Older call".to_owned(), Act::Tab(at + 1)));
    }
    if at > 0 {
        entries.push(("Newer call".to_owned(), Act::Tab(at - 1)));
    }
    blocks.push(Block::Buttons(entries));
    blocks
}

pub(super) fn recall(app: &App, cursor: &Cursor) -> Vec<Block> {
    let page = crate::recall::listing(app, &cursor.turn);
    let place = match (&page.older, &page.newer) {
        (None, None) => None,
        (Some(_), None) => Some("newest"),
        (None, Some(_)) => Some("oldest"),
        (Some(_), Some(_)) => Some("between"),
    };
    let head = match (app.recall.finished, page.entries.len(), place) {
        (false, 0, _) => "Recalls are still loading".to_owned(),
        (false, held, None) => format!("Still loading recalls · {held} so far"),
        (false, held, Some(place)) => {
            format!("Still loading recalls · {held} on this page · {place}")
        }
        (true, 0, _) if app.recall.incomplete => "Recalls could not be read".to_owned(),
        (true, held, Some(place)) => format!("{held} recalls on this page · {place}"),
        (true, 1, None) => "1 recall in the loaded history".to_owned(),
        (true, held, None) => format!("{held} recalls in the loaded history"),
    };
    let mut blocks = vec![
        Block::Head(head),
        Block::Soft(safe(crate::switcher::title(&app.transcript.info))),
    ];
    if app.recall.older_left_out {
        blocks.push(Block::Soft("Older recalls are not listed here.".into()));
    }
    if app.recall.incomplete {
        blocks.push(Block::Soft("Some recalls could not be read.".into()));
    }
    if place.is_some() {
        let stay = || cursor.turn.clone();
        blocks.push(buttons([
            ("Oldest", Act::Turn(crate::recall::Turn::Oldest)),
            ("Older", Act::Turn(page.older.unwrap_or_else(stay))),
            ("Newer", Act::Turn(page.newer.unwrap_or_else(stay))),
            ("Newest", Act::Turn(crate::recall::Turn::Newest)),
        ]));
    }
    blocks.push(Block::Gap);
    for (index, (entry, summary)) in page.entries.iter().enumerate() {
        let open = cursor.expanded == Some(index);
        blocks.push(item(
            format!("{} {}", if open { "▼" } else { "▶" }, safe(&summary.title)),
            safe(&summary.meta),
            Act::Expand(index),
        ));
        if open {
            for detail in ycoding_client::recall::details(entry, false) {
                blocks.push(Block::Soft(safe(&format!(
                    "{} {}",
                    detail.label, detail.value
                ))));
            }
        }
    }
    blocks.push(Block::Gap);
    blocks.push(buttons([
        ("Memory settings", Act::Run(Command::SessionMemory)),
        ("View context", Act::Run(Command::Context)),
        ("Session library", Act::Run(Command::Sessions)),
    ]));
    blocks
}
