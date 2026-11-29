use crate::{
    launch::VERSION,
    session::{App, Modal, SendState},
    terminal::{self, Frame, Ink, Line},
    transcript::Anchor,
    wire::field,
};
use serde_json::Value;

const WINDOW: usize = 400;

struct TranscriptLine {
    anchor: Anchor,
    line: Line,
}

fn dimensions((width, height): (usize, usize)) -> (usize, usize, usize) {
    let inset = if width >= 12 { 3 } else { 0 };
    (width.saturating_sub(inset * 2).max(1), height, inset)
}

fn transcript(app: &App, width: usize) -> (usize, usize, Vec<TranscriptLine>) {
    let messages = &app.transcript.messages;
    let anchor = app.transcript.anchor.as_ref().and_then(|anchor| {
        messages
            .iter()
            .position(|message| field(message, "id") == Some(&anchor.id))
    });
    let first = anchor.map_or(messages.len().saturating_sub(WINDOW), |index| {
        index.saturating_sub(WINDOW / 2)
    });
    let last = (first + WINDOW).min(messages.len());
    let root = app.transcript.info["parentID"].is_null();
    let mut result = Vec::new();
    for message in &messages[first..last] {
        let Some(id) = field(message, "id") else {
            continue;
        };
        let mut lines = message_lines(message, root, width);
        if message["type"] == "user" && !message["time"]["consumed"].is_number() {
            let receipt = app.receipt.as_ref().filter(|receipt| receipt.id == id);
            let (label, ink) = receipt.map_or(("✓", Ink::Subdued), |receipt| {
                (
                    if receipt.state == SendState::Sent {
                        "✓"
                    } else {
                        receipt.label()
                    },
                    if matches!(receipt.state, SendState::Uncertain | SendState::Rejected) {
                        Ink::Error
                    } else {
                        Ink::Subdued
                    },
                )
            });
            lines.push(Line::new(format!("     {label}"), ink));
        }
        result.extend(
            lines
                .into_iter()
                .enumerate()
                .map(|(offset, line)| TranscriptLine {
                    anchor: Anchor {
                        id: id.into(),
                        line: offset,
                    },
                    line,
                }),
        );
    }
    if last == messages.len() {
        for pending in &app.transcript.pending {
            let Some(id) = field(pending, "id") else {
                continue;
            };
            if pending["type"] != "user"
                || app.transcript.find(id).is_some()
                || app.receipt.as_ref().is_some_and(|receipt| receipt.id == id)
            {
                continue;
            }
            let label = if pending["delivery"] == "queue" {
                "✓ Queued"
            } else {
                "✓ Admitted"
            };
            let text = field(&pending["data"], "text").unwrap_or_default();
            result.extend(
                terminal::wrap(&format!("You  {text}\n     {label}"), width)
                    .into_iter()
                    .enumerate()
                    .map(|(offset, text)| TranscriptLine {
                        anchor: Anchor {
                            id: id.into(),
                            line: offset,
                        },
                        line: Line::new(text, Ink::Subdued),
                    }),
            );
        }
        if let Some(receipt) = &app.receipt
            && app.transcript.find(&receipt.id).is_none()
        {
            result.extend(
                terminal::wrap(&format!("You  {}", receipt.text()), width)
                    .into_iter()
                    .enumerate()
                    .map(|(offset, text)| TranscriptLine {
                        anchor: Anchor {
                            id: receipt.id.clone(),
                            line: offset,
                        },
                        line: Line::new(text, Ink::Normal),
                    }),
            );
            result.push(TranscriptLine {
                anchor: Anchor {
                    id: receipt.id.clone(),
                    line: usize::MAX,
                },
                line: Line::new(
                    format!("     {}", receipt.label()),
                    if matches!(receipt.state, SendState::Uncertain | SendState::Rejected) {
                        Ink::Error
                    } else {
                        Ink::Subdued
                    },
                ),
            });
        }
    }
    (first, last, result)
}

fn message_lines(message: &Value, root: bool, width: usize) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut push = |text: &str, ink| {
        lines.extend(
            terminal::wrap(text, width)
                .into_iter()
                .map(|text| Line::new(text, ink)),
        );
    };
    match field(message, "type") {
        Some("user") => {
            let text = message["text"].as_str().unwrap_or_default();
            if !text.is_empty() {
                push(&format!("You  {text}"), Ink::Normal);
            }
            if message["time"]["consumed"].is_number() {
                push("     ✓✓", Ink::Primary);
            }
        }
        Some("assistant") => {
            let mut labelled = false;
            if let Some(content) = message["content"].as_array() {
                for part in content {
                    match field(part, "type") {
                        Some("text") => {
                            if let Some(text) = field(part, "text") {
                                if !labelled {
                                    push("YCoding", Ink::Primary);
                                    labelled = true;
                                }
                                push(text, Ink::Normal);
                            }
                        }
                        Some("reasoning") => {
                            if let Some(text) = field(part, "text") {
                                push(&format!("· Reasoning  {text}"), Ink::Subdued);
                            }
                        }
                        Some("tool") => {
                            let name = field(part, "name").unwrap_or("Tool");
                            if root && matches!(name, "subagent" | "subagent_control") {
                                continue;
                            }
                            let status = field(&part["state"], "status").unwrap_or("unreported");
                            let name = if name == "decision" { "Decision" } else { name };
                            push(
                                &format!("· {name}  {status}"),
                                if status == "error" {
                                    Ink::Error
                                } else {
                                    Ink::Subdued
                                },
                            );
                            if status == "error"
                                && name != "Decision"
                                && let Some(reason) = field(&part["state"]["error"], "message")
                            {
                                push(reason, Ink::Error);
                            }
                        }
                        _ => {}
                    }
                }
            }
            if let Some(error) = field(&message["error"], "message") {
                push(error, Ink::Error);
            }
        }
        Some("synthetic") if message["metadata"].get("compactionCheckpoint").is_some() => {}
        Some("system" | "skill") => {
            if let Some(text) = field(message, "text") {
                push(text, Ink::Subdued);
            }
        }
        Some("compaction") => {
            let status = field(message, "status").unwrap_or("unreported");
            push(&format!("History compaction · {status}"), Ink::Subdued);
        }
        Some("shell") => {
            let status = field(message, "status").unwrap_or("unreported");
            push(&format!("· Shell  {status}"), Ink::Subdued);
        }
        Some("model-switched") => {
            if let Some(id) = field(&message["model"], "id") {
                push(&format!("Model selected · {id}"), Ink::Subdued);
            }
        }
        Some("agent-switched") => {
            if let Some(id) = field(message, "agent") {
                push(&format!("Agent selected · {id}"), Ink::Subdued);
            }
        }
        _ => {}
    }
    lines
}

fn transcript_start(lines: &[TranscriptLine], anchor: Option<&Anchor>, height: usize) -> usize {
    let tail = lines.len().saturating_sub(height);
    anchor
        .and_then(|anchor| {
            lines
                .iter()
                .position(|line| line.anchor == *anchor)
                .or_else(|| lines.iter().rposition(|line| line.anchor.id == anchor.id))
        })
        .map_or(tail, |position| position.min(tail))
}

fn normal_body_height(app: &App, width: usize, height: usize) -> usize {
    if height < 4 {
        return 0;
    }
    let max = ((height - 3) / 3).clamp(1, 5);
    let composer = app.draft.view(width.saturating_sub(2), max).0.len().max(1);
    height.saturating_sub(3 + composer)
}

pub(crate) fn scroll(app: &mut App, size: (usize, usize), back: bool) -> bool {
    let (width, height, _) = dimensions(size);
    let rows = normal_body_height(app, width, height).max(1);
    let (first, last, lines) = transcript(app, width);
    let current = transcript_start(&lines, app.transcript.anchor.as_ref(), rows);
    let next = if back {
        current.saturating_sub(rows.saturating_sub(1).max(1))
    } else {
        current
            .saturating_add(rows.saturating_sub(1).max(1))
            .min(lines.len().saturating_sub(rows))
    };
    if !back && next >= lines.len().saturating_sub(rows) && last == app.transcript.messages.len() {
        app.transcript.anchor = None;
    } else {
        app.transcript.anchor = lines.get(next).map(|line| line.anchor.clone());
    }
    back && first == 0 && next <= 2
}

pub(crate) fn frame(app: &App, size: (usize, usize)) -> Frame {
    let (width, height, inset) = dimensions(size);
    let mut lines = Vec::new();
    let mut cursor = None;
    if height == 0 || size.0 == 0 {
        return Frame {
            width: size.0,
            lines,
            cursor,
        };
    }
    let title = field(&app.transcript.info, "title").unwrap_or(if app.id.is_some() {
        "Session"
    } else {
        "New Session"
    });
    let state = if !app.online {
        "Disconnected"
    } else if !app.fresh {
        "Synchronizing"
    } else if !app.decisions.is_empty() {
        "Waiting for action"
    } else if app.transcript.running {
        "Running"
    } else {
        "Ready"
    };
    let model = field(&app.transcript.info["model"], "id");
    let profile = field(&app.transcript.info["model"], "profile");
    let mut header = format!("YCoding {VERSION} · {state}");
    if let Some(model) = model {
        header.push_str(&format!(" · {model}"));
    }
    if let Some(profile) = profile {
        header.push_str(&format!(" · {profile}"));
    }
    lines.push(Line::new(header, Ink::Chrome));
    if height >= 2 {
        let status = if app.leader.is_some() {
            "Ctrl+X then: l Sessions · n New · q Pending · r Reviews · d Steer · ? Help".into()
        } else if app.paging {
            "Loading older messages".into()
        } else {
            format!("{title} · {}", app.notice)
        };
        lines.push(Line::new(
            status,
            if app.danger {
                Ink::Warning
            } else {
                Ink::Subdued
            },
        ));
    }
    let body = height.saturating_sub(lines.len() + 1);
    match &app.modal {
        Modal::None => {
            let composer_rows = ((height.saturating_sub(3)) / 3).clamp(1, 5).min(body);
            let (draft, caret) = app.draft.view(width.saturating_sub(2), composer_rows);
            let chat = body.saturating_sub(draft.len());
            let (_, _, all) = transcript(app, width);
            let start = transcript_start(&all, app.transcript.anchor.as_ref(), chat);
            if all.is_empty() && chat > 0 {
                let text = if app.id.is_none() {
                    "Start a Session by typing a prompt."
                } else if app.fresh {
                    "No messages in this Session."
                } else {
                    "Loading Session"
                };
                lines.push(Line::new(text, Ink::Subdued));
            }
            lines.extend(
                all.into_iter()
                    .skip(start)
                    .take(chat)
                    .map(|entry| entry.line),
            );
            while lines.len() < height.saturating_sub(draft.len() + 1) {
                lines.push(Line::new("", Ink::Normal));
            }
            if composer_rows > 0 {
                let first = lines.len();
                for (index, text) in draft.into_iter().enumerate() {
                    lines.push(Line::new(
                        format!("{}{text}", if index == 0 { "> " } else { "  " }),
                        Ink::Composer,
                    ));
                }
                cursor = Some((
                    (inset + 2 + caret.0).min(size.0 - 1) as u16,
                    (first + caret.1).min(height - 1) as u16,
                ));
            }
        }
        Modal::Sessions(selected) => {
            let rows = app
                .list
                .iter()
                .map(|item| {
                    let title = field(item, "title").unwrap_or("Untitled Session");
                    let id = field(item, "id").unwrap_or_default();
                    format!("{title} · {id}")
                })
                .collect::<Vec<_>>();
            picker(
                &mut lines,
                "Sessions",
                &rows,
                *selected,
                body,
                "No matching Sessions",
            );
        }
        Modal::Decisions(selected) => {
            let rows = app
                .decisions
                .iter()
                .map(|item| item.title.clone())
                .collect::<Vec<_>>();
            picker(
                &mut lines,
                "Pending decisions",
                &rows,
                *selected,
                body,
                if app.fresh {
                    "No pending requests"
                } else {
                    "Waiting for current request state"
                },
            );
        }
        Modal::Pending(_) => {
            let rows = app
                .transcript
                .pending
                .iter()
                .map(|item| {
                    let state = field(item, "delivery").unwrap_or("pending");
                    let text = field(&item["data"], "text").unwrap_or("Non-user input");
                    format!("{state} · {text}")
                })
                .collect::<Vec<_>>();
            let selected = app.pending_target.as_deref().and_then(|id| {
                app.transcript
                    .pending
                    .iter()
                    .position(|item| field(item, "id") == Some(id))
            });
            picker(
                &mut lines,
                "Pending inputs",
                &rows,
                selected.unwrap_or(usize::MAX),
                body,
                "No pending inputs",
            );
        }
        Modal::Decision => {
            if let Some(editor) = &app.decision_draft {
                let limit = if height < 8 {
                    body.min(4)
                } else {
                    body.min(height * 65 / 100)
                };
                if limit > 0 {
                    lines.push(Line::new(editor.request.title.clone(), Ink::Warning));
                }
                let editing = if editor.request.input_hint.is_some() {
                    ((limit.saturating_sub(3)) / 2)
                        .max(1)
                        .min(limit.saturating_sub(2))
                } else {
                    0
                };
                let action_rows = usize::from(limit >= 2);
                let detail_height = limit.saturating_sub(1 + action_rows + editing);
                let details = editor
                    .request
                    .detail
                    .iter()
                    .flat_map(|line| terminal::wrap(line, width))
                    .collect::<Vec<_>>();
                let detail_first = editor
                    .scroll
                    .min(details.len().saturating_sub(detail_height));
                lines.extend(
                    details
                        .into_iter()
                        .skip(detail_first)
                        .take(detail_height)
                        .map(|text| Line::new(text, Ink::Subdued)),
                );
                if editing > 0 {
                    let (draft, caret) = editor.answer.view(width.saturating_sub(2), editing);
                    let first = lines.len();
                    for text in draft {
                        lines.push(Line::new(format!("> {text}"), Ink::Composer));
                    }
                    cursor = Some((
                        (inset + 2 + caret.0).min(size.0 - 1) as u16,
                        (first + caret.1).min(height - 1) as u16,
                    ));
                }
                if action_rows > 0 {
                    let action = editor
                        .selected
                        .and_then(|index| editor.request.actions.get(index))
                        .copied();
                    let description = if let Some(action) = action {
                        format!("▸ {action}  ·  Ctrl+G confirm")
                    } else {
                        editor.request.input_hint.map_or_else(
                            || "Tab to choose an action".into(),
                            |text| format!("{text} · Tab choose action"),
                        )
                    };
                    lines.push(Line::new(
                        description,
                        if action.is_some() {
                            Ink::Selected
                        } else {
                            Ink::Subdued
                        },
                    ));
                }
            }
        }
        Modal::Help => {
            for line in [
                "Keyboard shortcuts",
                "Enter send/steer  ·  Ctrl+Q queue  ·  Ctrl+J new line",
                "Page Up / Page Down scroll  ·  Ctrl+R refresh",
                "Ctrl+X L Sessions  ·  Ctrl+X N new Session",
                "Ctrl+X R decision requests  ·  Ctrl+X Q pending inputs",
                "Ctrl+X D steer  ·  Esc then Ctrl+G interrupt",
                "Ctrl+C quit  ·  /discard-send restore unresolved text",
            ]
            .into_iter()
            .take(body)
            {
                lines.push(Line::new(line, Ink::Subdued));
            }
        }
    }
    if height >= 3 {
        lines.resize_with(height - 1, || Line::new("", Ink::Normal));
        let footer = match app.modal {
            Modal::None if width < 60 => {
                if app.fresh {
                    "Enter send · ^Q queue · ^X ? help"
                } else {
                    "Draft retained · ^R refresh · ^C quit"
                }
            }
            Modal::None => {
                if app.fresh {
                    "Enter send · Ctrl+Q queue · Ctrl+X ? shortcuts · Ctrl+C quit"
                } else {
                    "Draft retained · Ctrl+R refresh · Ctrl+C quit"
                }
            }
            Modal::Sessions(_) => "↑↓ select · Enter open · Ctrl+R refresh · Esc close",
            Modal::Decisions(_) => "↑↓ select · Enter inspect · Ctrl+R refresh · Esc close",
            Modal::Decision => "Tab action · Ctrl+G confirm · PgUp/PgDn details · Esc back",
            Modal::Pending(_) => "↑↓ select · s steer · d withdraw · Esc close",
            Modal::Help => "Esc close · Ctrl+C quit",
        };
        let history = if app.transcript.checkpoint {
            Some("History checkpoint")
        } else if normal_history_start(app) {
            Some("Beginning of history")
        } else {
            None
        };
        let footer = if width >= 84 && matches!(app.modal, Modal::None) {
            history.map_or_else(|| footer.into(), |state| format!("{footer} · {state}"))
        } else {
            footer.into()
        };
        lines.push(Line::new(footer, Ink::Subdued));
    }
    lines.truncate(height);
    for line in &mut lines {
        let text = terminal::trim_cells(&terminal::safe(&line.text), width);
        line.text = format!("{}{text}", " ".repeat(inset));
    }
    Frame {
        width: size.0,
        lines,
        cursor,
    }
}

fn normal_history_start(app: &App) -> bool {
    app.transcript.anchor.is_some() && app.transcript.before.is_none() && app.fresh
}

fn picker(
    lines: &mut Vec<Line>,
    title: &str,
    items: &[String],
    selected: usize,
    body: usize,
    empty: &str,
) {
    if body == 0 {
        return;
    }
    lines.push(Line::new(title, Ink::Primary));
    if body == 1 {
        return;
    }
    if items.is_empty() {
        lines.push(Line::new(empty, Ink::Subdued));
        return;
    }
    let first = if selected >= items.len() {
        0
    } else {
        selected.saturating_sub(body.saturating_sub(2))
    };
    lines.extend(
        items
            .iter()
            .enumerate()
            .skip(first)
            .take(body - 1)
            .map(|(index, text)| {
                if index == selected {
                    Line::new(format!("▸ {text}"), Ink::Selected)
                } else {
                    Line::new(format!("  {text}"), Ink::Normal)
                }
            }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hidden_assistant_parts_do_not_reserve_empty_rows() {
        assert!(message_lines(&json!({"id":"msg_a","type":"assistant","content":[{"type":"tool","name":"subagent","state":{"status":"running"}}]}),true,20).is_empty());
        let lines = message_lines(
            &json!({"id":"msg_a","type":"assistant","content":[{"type":"tool","name":"decision","state":{"status":"completed","content":"secret"}},{"type":"text","text":"Reply"}]}),
            true,
            30,
        );
        assert_eq!(
            lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>(),
            ["· Decision  completed", "YCoding", "Reply"]
        );
    }
}
