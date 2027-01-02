use super::{Act, Block, Cursor, buttons, item, safe};
use crate::{message, palette::Command, session::App, wire::field};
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
        Block::Head(format!("Session goal · {state}")),
        Block::Text(match text {
            Some(text) => safe(text),
            None if app.autonomy.is_null() => "Waiting for goal status.".into(),
            None => "No goal set.".into(),
        }),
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
        .map(|(provider, id)| safe(&crate::chrome::model_id_label(provider, id)));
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

struct Call<'a> {
    message: &'a str,
    id: &'a str,
    part: &'a Value,
}

impl Call<'_> {
    fn target(&self) -> Option<String> {
        serde_json::to_string(&(self.message, self.id)).ok()
    }
}

fn calls(app: &App) -> impl Iterator<Item = Call<'_>> {
    let history = &app.transcript;
    history
        .away()
        .then(|| history.newest())
        .into_iter()
        .flatten()
        .rev()
        .chain(history.messages.iter().rev())
        .filter(|message| {
            message["type"] == "assistant"
                && field(message, "sessionID").is_none_or(|id| Some(id) == app.id.as_deref())
        })
        .flat_map(|message| {
            message["content"]
                .as_array()
                .into_iter()
                .flatten()
                .rev()
                .filter(|part| part["type"] == "tool")
                .filter_map(move |part| {
                    Some(Call {
                        message: field(message, "id")?,
                        id: field(part, "id")?,
                        part,
                    })
                })
        })
}

pub(super) fn latest_tool(app: &App) -> Option<String> {
    calls(app).next()?.target()
}

pub(super) fn tool_details(app: &App, cursor: &Cursor) -> Vec<Block> {
    let mut tools = calls(app);
    let mut newer = None;
    let call = if let Some(target) = cursor.target.as_deref() {
        let pair = serde_json::from_str::<(String, String)>(target).ok();
        let found = tools.find(|call| {
            if pair
                .as_ref()
                .is_some_and(|(message, part)| call.message == message && call.id == part)
            {
                return true;
            }
            newer = call.target();
            false
        });
        let Some(call) = found else {
            return vec![Block::Soft(
                "The selected tool call is no longer loaded. Return to its message to review it."
                    .into(),
            )];
        };
        call
    } else {
        let Some(call) = tools.next() else {
            return vec![Block::Soft("No tool calls in the loaded history.".into())];
        };
        call
    };
    let older = tools.next().and_then(|call| call.target());
    let part = call.part;
    let name = field(part, "name").unwrap_or("tool");
    let protected = message::protected_tool(part);
    let state = &part["state"];
    let time = |key: &str| {
        part["time"][key]
            .as_f64()
            .filter(|v| v.is_finite() && *v >= 0.)
            .map(|v| v as u64)
    };
    let duration = time("completed")
        .zip(time("ran").or_else(|| time("created")))
        .and_then(|(end, start)| end.checked_sub(start))
        .map_or_else(|| "duration not reported".into(), |ms| format!("{ms} ms"));
    if let Some(summary) = crate::attachment::media_summary(part) {
        let video = crate::video::tool(part);
        let mut blocks = vec![
            Block::Head(if video { "Video" } else { "Image" }.into()),
            Block::Soft(duration),
            Block::Gap,
        ];
        blocks.extend(summary.lines().map(|line| Block::Text(safe(line))));
        let mut entries = Vec::new();
        if video || crate::attachment::image_calls(part, "", "").any(|call| call.original.is_some())
        {
            entries.push(("Files and artifacts".into(), Act::Run(Command::Files)));
        }
        if let Some(target) = older {
            entries.push(("Older call".into(), Act::Tab(target)));
        }
        if let Some(target) = newer {
            entries.push(("Newer call".into(), Act::Tab(target)));
        }
        if !entries.is_empty() {
            blocks.push(Block::Buttons(entries));
        }
        return blocks;
    }
    let mut blocks = vec![Block::Head(if name == "decision" {
        message::tool_label(part)
    } else {
        safe(name)
    })];
    blocks.push(Block::Soft(format!(
        "{} · {duration}",
        safe(message::tool_status(part))
    )));
    if !protected {
        blocks.push(Block::Soft(format!(
            "{} · {}",
            safe(call.message),
            safe(call.id)
        )));
    }
    let input = &state["input"];
    let path = field(input, "filePath")
        .or_else(|| field(input, "path"))
        .filter(|path| !path.is_empty());
    if name != "decision" {
        blocks.push(Block::Gap);
        blocks.push(Block::Head("Input".into()));
        if !protected && let Some(command) = field(input, "command") {
            blocks.push(Block::Text(format!("$ {}", safe(command))));
        } else if !protected && let Some(path) = path {
            blocks.push(Block::Text(safe(path)));
        } else if protected || input.is_object() {
            blocks.push(Block::Text(message::tool_label(part)));
        } else {
            blocks.push(Block::Soft("Input not reported".into()));
        }
        blocks.push(Block::Head("Output".into()));
    }
    let mut entries = Vec::new();
    let text = message::output_of(part)
        .filter(|text| !text.is_empty())
        .or_else(|| {
            field(state, "output")
                .filter(|value| !protected && !value.is_empty())
                .map(str::to_owned)
        });
    if let Some(text) = text {
        blocks.extend(
            text.lines()
                .map(|line| Block::Text(crate::terminal::safe(line))),
        );
        entries.push(("Copy output".into(), Act::Copy(text)));
    } else if name != "decision" {
        blocks.push(Block::Soft(if protected {
            "No public result reported".into()
        } else {
            "No text output reported".into()
        }));
    }
    if !protected
        && let (Some(owner), Some(id)) = (&app.id, field(&state["structured"], "shellID"))
        && app
            .shells
            .iter()
            .any(|shell| shell.id == id && &shell.owner == owner)
    {
        entries.push((
            "Open shell output".into(),
            Act::Shell(owner.clone(), id.to_owned()),
        ));
    }
    if let Some(path) = path
        && matches!(name, "read" | "edit" | "write")
    {
        entries.push(("Source file".into(), Act::Source(path.to_owned())));
    }
    if let Some(target) = older {
        entries.push(("Older call".into(), Act::Tab(target)));
    }
    if let Some(target) = newer {
        entries.push(("Newer call".into(), Act::Tab(target)));
    }
    if !entries.is_empty() {
        blocks.push(Block::Gap);
        blocks.push(Block::Buttons(entries));
    }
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

#[cfg(test)]
mod tests {
    use super::Act;
    use crate::{
        browse,
        terminal::Key,
        testing,
        tool_page::{Kind, Page},
    };
    use serde_json::{Value, json};

    fn details(part: Value, size: (usize, usize)) -> (String, Option<Act>) {
        let mut app = browse::sample();
        app.transcript.messages =
            vec![json!({"id":"msg_opaque","type":"assistant","content":[part]})];
        let mut page = Page::open(Kind::ToolDetails);
        page.pin_latest_tool(&app);
        let body = testing::grid(&crate::tool_page::frame(&app, &page, size, 0))
            .rows()
            .join("\n");
        (body, page.key(&app, &Key::Enter, size))
    }

    #[test]
    fn tool_display_details_use_the_safe_request_and_copy_only_the_public_result() {
        let reply = json!({"type":"status","status":{"state":"paused","platform":"macos",
            "generation":"opaque","label":"hidden title","reason":"dialog"}});
        let part = json!({"type":"tool","name":"interaction","id":"call_opaque","state":{
            "status":"completed","input":{"operation":"perform","generation":"opaque","revision":15,
                "action":{"platform":"macos","type":"setValue","text":"hidden","elementID":"opaque"}},
            "structured":reply,"content":[{"type":"text","text":reply.to_string()}],"output":"hidden fallback"}});
        for size in [(80, 24), (110, 50)] {
            let (text, action) = details(part.clone(), size);
            for visible in [
                "Interaction · Perform · macOS set value",
                "paused · dialog",
                "Copy output",
            ] {
                assert!(text.contains(visible), "{visible}\n{text}");
            }
            for private in [
                "hidden",
                "opaque",
                "generation",
                "revision",
                "{\"",
                "[object Object]",
            ] {
                assert!(!text.contains(private), "{private}\n{text}");
            }
            assert_eq!(action, Some(Act::Copy("paused · dialog".into())));
        }
    }

    #[test]
    fn tool_display_details_never_recover_private_content_from_fallback_output() {
        for (tool, input, structured, expected) in [
            (
                "interaction",
                json!({"operation":"observe","generation":"opaque"}),
                json!({}),
                "Interaction · Observe",
            ),
            (
                "decision",
                json!({"provider":"agent","request":{"questions":[{"name":"hidden"}]}}),
                json!({}),
                "Decision · agent · 1 question",
            ),
            (
                "execute",
                json!({"code":"hidden"}),
                json!({"toolCalls":[{"tool":"interaction","name":"interaction","status":"running","input":{"operation":"run","script":{"mode":"code","source":"hidden"}}}]}),
                "Interaction · Run code",
            ),
        ] {
            let part = json!({"type":"tool","id":"call_opaque","name":tool,"state":{"status":"completed",
                "input":input,"structured":structured,"content":[],"output":"hidden fallback"}});
            let (text, action) = details(part, (80, 24));
            assert!(
                !text.contains("hidden") && !text.contains("opaque"),
                "{text}"
            );
            assert!(text.contains(expected), "{expected}\n{text}");
            assert!(!text.contains("Copy output"), "{text}");
            assert_eq!(action, None);
        }
    }

    #[test]
    fn tool_display_details_retain_read_path_and_exact_copy() {
        let part = json!({"type":"tool","id":"call_read","name":"read","state":{"status":"completed",
            "input":{"path":"src/lib.rs"},"content":[{"type":"text","text":"first\n  second"}]}});
        let (text, action) = details(part, (80, 24));
        for visible in [
            "src/lib.rs",
            "first",
            "  second",
            "Source file",
            "Copy output",
        ] {
            assert!(text.contains(visible), "{visible}\n{text}");
        }
        assert_eq!(action, Some(Act::Copy("first\n  second".into())));
    }

    #[test]
    fn tool_display_details_keep_unrelated_output_fallback_and_prefer_the_real_result() {
        for (content, expected) in [
            (json!([]), "reported fallback"),
            (
                json!([{"type":"text","text":"original result"}]),
                "original result",
            ),
        ] {
            let part = json!({"type":"tool","id":"call_audit","name":"project_audit","state":{"status":"completed",
                "input":{"scope":"public"},"content":content,"output":"reported fallback"}});
            let (text, action) = details(part, (80, 24));
            assert!(text.contains(expected), "{text}");
            assert_eq!(action, Some(Act::Copy(expected.into())));
        }
    }
}
