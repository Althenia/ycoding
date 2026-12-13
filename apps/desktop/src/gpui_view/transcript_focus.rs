use std::{cell::RefCell, collections::HashSet, rc::Rc, time::Duration};

use gpui::{
    AnimationExt as _, AnyElement, Bounds, Div, ElementId, FontWeight, Role, SharedString,
    Stateful, Window, canvas, div, point, prelude::*, px, relative, rgb, size,
};

use super::{
    SceneProbe, Scoper, Section, TranscriptDisclosure, TranscriptText, TranscriptUi, action_button,
    attachment_chip, bubble_click, conversation_inset, delivery_status_view, desk, disabled_button,
    feedback_view, message_overlay, scoped_markdown, section_element, tracker, transcript,
    transcript_notice,
};
use crate::{
    atelier::{Status, Unit},
    gpui_host::{motion, shell},
    presentation::{Grouping, Presentation, ShellPalette},
    ui::{self, Intent, Read},
    view::{ToolItem, TranscriptBlock},
};

const DASH: f32 = 6.;
const GAP: f32 = 5.;
const MARCH: f32 = 4.;
const ENTRY_MS: f32 = 110.;
const STAGGER_MS: f32 = 10.;
const STAGGER_CAP: usize = 3;
const REST: f32 = 0.5;

/// What a tool row stands for: an ordinary tool, a subagent launch or a failed tool.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ToolKind {
    Tool,
    Subagent,
    Error,
}

#[derive(Clone)]
struct Tool {
    item: ToolItem,
    kind: ToolKind,
    family: String,
    label: String,
    millis: Option<u64>,
    child: Option<String>,
}

enum Entry<'a> {
    Compaction {
        message: &'a ui::Message,
        compaction: &'a ui::Compaction,
    },
    Prompt(&'a ui::Message),
    Details {
        unit: &'a Unit,
        expanded: bool,
    },
    Thought {
        message: &'a ui::Message,
        index: usize,
        text: String,
        seconds: Option<u64>,
    },
    Tool {
        message: &'a ui::Message,
        tool: Box<Tool>,
        lead: bool,
    },
    Reply {
        message: &'a ui::Message,
        index: usize,
        text: String,
        lead: bool,
    },
    Captured(&'a ui::Message),
    Notice(&'a ui::TranscriptNotice),
    Gate {
        request: &'a ui::PendingRequest,
        first: bool,
    },
}

fn is_exploration_tool(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "read"
            | "glob"
            | "grep"
            | "list"
            | "ls"
            | "search"
            | "codesearch"
            | "websearch"
            | "web_search"
            | "webfetch"
            | "lsp"
            | "inspect"
            | "inspect_read"
            | "inspect_list"
            | "inspect_search"
            | "todowrite"
            | "todoread"
            | "skill"
            | "decision"
            | "memory"
    )
}

fn is_process_tool(tool: &Tool, running_unit: bool) -> bool {
    if tool.kind == ToolKind::Error {
        return false;
    }
    if tool.family.eq_ignore_ascii_case("goal") {
        return true;
    }
    if is_exploration_tool(&tool.family) {
        return true;
    }
    running_unit
        && matches!(
            tool.item.status.to_ascii_lowercase().as_str(),
            "running" | "pending" | "streaming"
        )
}

fn input_field(input: &str) -> Option<String> {
    let value = serde_json::from_str::<serde_json::Value>(input).ok()?;
    [
        "command",
        "filePath",
        "path",
        "pattern",
        "url",
        "query",
        "description",
    ]
    .iter()
    .find_map(|key| value.get(key)?.as_str().map(str::to_owned))
    .filter(|text| !text.trim().is_empty())
}

fn tool(message: &ui::Message, item: ToolItem) -> Tool {
    let part = message.parts.iter().find_map(|part| match part {
        ui::MessagePart::Tool {
            id,
            name,
            status,
            input,
            time,
            structured,
            error,
            ..
        } if *id == item.id => Some((name, status, input, *time, structured, error)),
        _ => None,
    });
    let (family, failed, label, millis, child) = match part {
        Some((name, status, input, time, structured, error)) => (
            name.clone(),
            matches!(
                crate::atelier::tool_outcome(name, status, structured.as_deref(), error.is_some())
                    .0,
                "failed" | "error"
            ),
            input_field(input),
            time.completed
                .zip(time.ran.or(time.created))
                .and_then(|(end, start)| (end > start).then_some(end - start)),
            crate::atelier::child_session(structured.as_deref()),
        ),
        None => (
            item.display_name.clone(),
            item.error.is_some(),
            None,
            None,
            None,
        ),
    };
    let kind = if failed || item.error.is_some() {
        ToolKind::Error
    } else if matches!(family.as_str(), "subagent" | "task") {
        ToolKind::Subagent
    } else {
        ToolKind::Tool
    };
    Tool {
        label: crate::view::safe_text(&label.unwrap_or_else(|| item.display_name.clone())),
        item,
        kind,
        family,
        millis,
        child,
    }
}

fn entries<'a>(
    messages: &'a [ui::Message],
    units: &'a [Unit],
    notices: &'a [ui::TranscriptNotice],
    has_older_history: bool,
    presentation: Presentation,
    gates: &[&'a ui::PendingRequest],
    details_all: bool,
    details_flipped: &HashSet<String>,
) -> Vec<Entry<'a>> {
    #[cfg(test)]
    tests::PROJECTIONS.update(|count| count + 1);
    let separate = Presentation {
        grouping: Grouping::Separate,
        ..presentation
    };
    let floor = transcript_notice::window_floor(messages, has_older_history);
    let slots = transcript_notice::placements_with_floor(messages, notices, floor);
    let mut unit_of: std::collections::HashMap<&'a str, &'a Unit> =
        std::collections::HashMap::new();
    let mut final_text: std::collections::HashMap<&'a str, (&'a str, usize)> =
        std::collections::HashMap::new();
    let mut hidden_counts: std::collections::HashMap<&'a str, usize> =
        std::collections::HashMap::new();
    for unit in units {
        for id in &unit.message_ids {
            unit_of.insert(id.as_str(), unit);
        }
    }
    for message in messages {
        if message.from_user || message.compaction().is_some() {
            continue;
        }
        let Some(unit) = unit_of.get(message.id.as_str()).copied() else {
            continue;
        };
        let blocks = crate::view::transcript_blocks(message, separate);
        for block in &blocks {
            if let TranscriptBlock::Text { index, text } = block
                && !text.trim().is_empty()
            {
                final_text.insert(unit.id.as_str(), (message.id.as_str(), *index));
            }
        }
    }
    let mut slot_owner: Vec<Option<&'a Unit>> = vec![None; messages.len() + 1];
    let mut current_unit: Option<&'a Unit> = None;
    for (index, message) in messages.iter().enumerate() {
        let next_unit = unit_of.get(message.id.as_str()).copied();
        slot_owner[index] = current_unit.or(next_unit);
        if next_unit.is_some() {
            current_unit = next_unit;
        }
    }
    slot_owner[messages.len()] = current_unit;
    for (index, slot) in slots.iter().enumerate() {
        if let Some(unit) = slot_owner[index] {
            *hidden_counts.entry(unit.id.as_str()).or_default() += slot.len();
        }
    }
    for message in messages {
        if message.from_user || message.compaction().is_some() {
            continue;
        }
        let Some(unit) = unit_of.get(message.id.as_str()).copied() else {
            continue;
        };
        let running = unit.status == Status::Running;
        let final_target = final_text.get(unit.id.as_str()).copied();
        let blocks = crate::view::transcript_blocks(message, separate);
        let entry = hidden_counts.entry(unit.id.as_str()).or_default();
        for block in blocks {
            match block {
                TranscriptBlock::Reasoning { .. } => *entry += 1,
                TranscriptBlock::Text { index, .. } => {
                    if final_target != Some((message.id.as_str(), index)) {
                        *entry += 1;
                    }
                }
                TranscriptBlock::Tools { items, .. } => {
                    for item in items {
                        let built = tool(message, item);
                        if is_process_tool(&built, running) {
                            *entry += 1;
                        }
                    }
                }
            }
        }
    }
    let is_expanded = |unit: &Unit| details_all != details_flipped.contains(&unit.id);
    let show_details_row = |unit: &Unit| {
        hidden_counts.get(unit.id.as_str()).copied().unwrap_or(0) > 0
            || unit.tools > 0
            || unit.steps > 1
            || !unit.attachments.is_empty()
    };
    let mut emitted_details: HashSet<&'a str> = HashSet::new();
    let mut out = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        if let Some(slot) = slots.get(index) {
            let expanded = slot_owner[index].map_or(details_all, is_expanded);
            if expanded {
                out.extend(slot.iter().copied().map(Entry::Notice));
            }
        }
        if let Some(compaction) = message.compaction() {
            out.push(Entry::Compaction {
                message,
                compaction,
            });
            continue;
        }
        if message.from_user {
            out.push(Entry::Prompt(message));
            if let Some(unit) = unit_of.get(message.id.as_str()).copied()
                && unit.id == message.id
                && show_details_row(unit)
                && emitted_details.insert(unit.id.as_str())
            {
                out.push(Entry::Details {
                    unit,
                    expanded: is_expanded(unit),
                });
            }
            continue;
        }
        let unit = unit_of.get(message.id.as_str()).copied();
        if let Some(unit) = unit
            && unit.prompt.is_none()
            && show_details_row(unit)
            && emitted_details.insert(unit.id.as_str())
        {
            out.push(Entry::Details {
                unit,
                expanded: is_expanded(unit),
            });
        }
        let expanded = unit.map_or(details_all, is_expanded);
        let running = unit.is_some_and(|unit| unit.status == Status::Running);
        let final_target = unit.and_then(|unit| final_text.get(unit.id.as_str()).copied());
        let blocks = crate::view::transcript_blocks(message, separate);
        enum KeptBlock {
            Text {
                index: usize,
                text: String,
            },
            Reasoning {
                index: usize,
                text: String,
                seconds: Option<u64>,
            },
            Tools(Vec<Tool>),
        }
        let mut kept = Vec::new();
        for block in blocks {
            match block {
                TranscriptBlock::Text { index, text } => {
                    if expanded
                        || final_target.is_none_or(|target| target == (message.id.as_str(), index))
                    {
                        kept.push(KeptBlock::Text { index, text });
                    }
                }
                TranscriptBlock::Reasoning {
                    index,
                    text,
                    seconds,
                } => {
                    if expanded {
                        kept.push(KeptBlock::Reasoning {
                            index,
                            text,
                            seconds,
                        });
                    }
                }
                TranscriptBlock::Tools { items, .. } => {
                    let tools: Vec<Tool> = items
                        .into_iter()
                        .map(|item| tool(message, item))
                        .filter(|built| {
                            if built.family.eq_ignore_ascii_case("goal")
                                && built.kind != ToolKind::Error
                            {
                                return false;
                            }
                            expanded || !is_process_tool(built, running)
                        })
                        .collect();
                    if !tools.is_empty() {
                        kept.push(KeptBlock::Tools(tools));
                    }
                }
            }
        }
        if kept.is_empty() {
            if expanded {
                out.push(Entry::Captured(message));
            }
            continue;
        }
        let lead = kept
            .iter()
            .position(|block| matches!(block, KeptBlock::Text { .. } | KeptBlock::Tools(_)));
        for (position, block) in kept.into_iter().enumerate() {
            let lead = lead == Some(position);
            match block {
                KeptBlock::Text { index, text } => out.push(Entry::Reply {
                    message,
                    index,
                    text,
                    lead,
                }),
                KeptBlock::Reasoning {
                    index,
                    text,
                    seconds,
                } => out.push(Entry::Thought {
                    message,
                    index,
                    text,
                    seconds,
                }),
                KeptBlock::Tools(tools) => {
                    for (offset, tool) in tools.into_iter().enumerate() {
                        out.push(Entry::Tool {
                            message,
                            tool: Box::new(tool),
                            lead: lead && offset == 0,
                        });
                    }
                }
            }
        }
        out.push(Entry::Captured(message));
    }
    if let Some(slot) = slots.get(messages.len()) {
        let expanded = slot_owner[messages.len()].map_or(details_all, is_expanded);
        if expanded {
            out.extend(slot.iter().copied().map(Entry::Notice));
        }
    }
    out.extend(
        gates
            .iter()
            .enumerate()
            .map(|(index, request)| Entry::Gate {
                request,
                first: index == 0,
            }),
    );
    out
}

/// The label of the newest running tool, for the live row above the composer.
pub fn running_tool(messages: &[ui::Message]) -> Option<String> {
    messages
        .iter()
        .rev()
        .filter(|message| !message.from_user && message.compaction().is_none())
        .flat_map(|message| message.parts.iter().rev())
        .find_map(|part| match part {
            ui::MessagePart::Tool {
                name,
                input,
                status,
                executed,
                ..
            } if matches!(status.as_str(), "running" | "pending") => {
                let label = input_field(input)
                    .unwrap_or_else(|| crate::view::format_tool_name(name, *executed).0);
                Some(crate::view::safe_text(&label))
            }
            _ => None,
        })
}

pub fn live_activity(messages: &[ui::Message]) -> Option<String> {
    if let Some(tool) = running_tool(messages) {
        return Some(format!("{tool}…"));
    }
    let last = messages
        .iter()
        .rev()
        .find(|message| !message.from_user && message.compaction().is_none())?;
    if !last.streaming {
        return None;
    }
    match last.parts.last() {
        Some(ui::MessagePart::Reasoning(part)) if part.completed.is_none() => {
            Some("Thinking".into())
        }
        Some(ui::MessagePart::Text(_)) => Some("Writing".into()),
        _ => Some("Thinking".into()),
    }
}

pub(super) fn displayed_phase(state: &ui::State) -> bool {
    matches!(
        state.connection.phase,
        ui::ConnectionPhase::Reconnecting | ui::ConnectionPhase::Ready { .. }
    )
}

pub(super) fn older_history(state: &ui::State, submit: &Rc<dyn Fn(Intent)>) -> Vec<AnyElement> {
    let Some(history) = state.chat.transcript_pages.as_ref().filter(|history| {
        displayed_phase(state)
            && state.chat.selected_session.as_deref() == Some(&history.page.session)
            && matches!(&state.chat.transcript, Read::Ready(transcript) if transcript.revision == history.revision)
    }) else {
        return Vec::new();
    };
    let actionable = state.connection.revision() == Some(history.revision)
        && state.connection.generation == history.generation;
    let mut rows = Vec::new();
    if let Some(error) = &history.error {
        rows.push(crate::view::safe_text(error).into_any_element());
    }
    if let Some(cursor) = &history.page.before {
        rows.push(if history.loading {
            "Reading older history…".into_any_element()
        } else if actionable {
            let intent = Intent::MoreTranscript {
                revision: history.revision,
                session_id: history.page.session.clone(),
                cursor: cursor.clone(),
            };
            let submit = submit.clone();
            action_button(
                "more-transcript".into(),
                "Load older messages".into(),
                "Load older messages".into(),
                None,
                Rc::new(move || submit(intent.clone())),
            )
            .into_any_element()
        } else {
            disabled_button(
                "more-transcript".into(),
                "Load older messages",
                "Load older messages".into(),
            )
            .into_any_element()
        });
    }
    rows
}

pub(super) fn attachment_controls(
    state: &ui::State,
    message: &ui::Message,
    actionable_revision: Option<u64>,
    save_attachment: &Rc<dyn Fn(u64, String, String, String)>,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
) -> Vec<AnyElement> {
    let mut controls = Vec::new();
    let Some(session) = &state.chat.session else {
        return controls;
    };
    for part in &message.parts {
        let ui::MessagePart::Attachment { name, digest, .. } = part else {
            continue;
        };
        if !state.attachment.as_ref().is_some_and(|item| item.pending) {
            let label = format!("Save attachment: {}", crate::view::safe_text(name));
            let button_id = format!("save-{}-{digest}", message.id);
            controls.push(if let Some(revision) = actionable_revision {
                let action = save_attachment.clone();
                let session_id = session.id.clone();
                let message_id = message.id.clone();
                let digest = digest.clone();
                attachment_chip(
                    action_button(
                        button_id,
                        label.clone(),
                        label,
                        None,
                        Rc::new(move || {
                            action(
                                revision,
                                session_id.clone(),
                                message_id.clone(),
                                digest.clone(),
                            )
                        }),
                    ),
                    palette,
                )
                .into_any_element()
            } else {
                attachment_chip(disabled_button(button_id, &label, label.clone()), palette)
                    .into_any_element()
            });
        }
        if let Some(item) = state
            .attachment
            .as_ref()
            .filter(|item| item.message_id == message.id && item.digest == *digest)
        {
            controls.push(item.notice.clone().into_any_element());
            if item.pending {
                let cancel = submit.clone();
                controls.push(
                    action_button(
                        "cancel-attachment".into(),
                        "Cancel attachment save".into(),
                        "Cancel attachment save".into(),
                        None,
                        Rc::new(move || cancel(Intent::CancelAttachment)),
                    )
                    .into_any_element(),
                );
            }
        }
    }
    controls
}

pub(super) fn captured_disclosures(
    captured: Option<&crate::captured_origin::CapturedOrigins>,
    message: &ui::Message,
    theme: &'static str,
    scoper: &Scoper,
) -> Vec<TranscriptDisclosure> {
    let Some(captured) = captured else {
        return Vec::new();
    };
    captured
        .groups
        .iter()
        .filter(|group| group.message == message.id)
        .enumerate()
        .map(|(index, group)| {
            let path = crate::view::safe_text(&group.path);
            let summary = format!(
                "Captured changes · {path} · {} · +{} −{}",
                crate::view::safe_text(&group.status),
                group.additions,
                group.deletions,
            );
            let evidence = group.files.iter().map(|file| {
                let path = crate::view::safe_text(&file.path);
                Section::Plain(match &file.patch {
                    Some(patch) => format!("{path}\n{}", crate::view::safe_text(patch)),
                    None => format!("{path} · patch unavailable"),
                })
            });
            TranscriptDisclosure {
                id: format!(
                    "captured-origin-{}-{}-{index}",
                    captured.owner.session, message.id,
                )
                .into(),
                summary,
                sections: evidence.collect(),
                reasoning: false,
                theme,
                initially_open: false,
                scoper: Some(scoper.nested(&format!("c{index}"))),
            }
        })
        .collect()
}

/// What may move on this folio. Nothing moves while the folio is idle.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Liveness {
    pub gate: bool,
    pub stream: bool,
}

pub(crate) fn liveness(animate: bool, gates: usize, streaming: bool) -> Liveness {
    if !animate {
        return Liveness::default();
    }
    Liveness {
        gate: gates > 0,
        stream: streaming,
    }
}

#[derive(Clone, Copy)]
struct Beat {
    phase: f32,
    breath: f32,
}

const RESTING: Beat = Beat {
    phase: 0.,
    breath: REST,
};

fn beat(delta: f32) -> Beat {
    Beat {
        phase: delta * MARCH * (DASH + GAP),
        breath: motion::breath(delta),
    }
}

fn prompt_texts(message: &ui::Message) -> Vec<(usize, String)> {
    if message.parts.is_empty() {
        return vec![(0, crate::view::safe_text(&message.text))];
    }
    let markers = message
        .parts
        .iter()
        .filter_map(|part| match part {
            ui::MessagePart::Attachment { name, mime, .. } if mime.starts_with("image/") => {
                Some(name)
            }
            _ => None,
        })
        .enumerate()
        .map(|(index, name)| {
            let number = name
                .strip_prefix("Image ")
                .and_then(|stem| stem.strip_suffix(".png"))
                .filter(|number| {
                    !number.starts_with('0') && number.bytes().all(|byte| byte.is_ascii_digit())
                })
                .and_then(|number| number.parse::<usize>().ok())
                .unwrap_or(index + 1);
            format!("[Image {number}]")
        })
        .collect::<Vec<_>>();
    message
        .parts
        .iter()
        .enumerate()
        .filter_map(|(index, part)| match part {
            ui::MessagePart::Text(text) if !text.trim().is_empty() => {
                let mut text = crate::view::safe_text(text);
                for marker in &markers {
                    if let Some(at) = text.find(marker)
                        && text.rfind(marker) == Some(at)
                    {
                        let end = at + marker.len();
                        let space = usize::from(text[end..].starts_with(' '));
                        let before =
                            usize::from(end + space == text.len() && text[..at].ends_with(' '));
                        text.replace_range(at - before..end + space, "");
                    }
                }
                (!text.trim().is_empty()).then_some((index, text))
            }
            _ => None,
        })
        .collect()
}

fn prompt_images(
    state: &ui::State,
    message: &ui::Message,
    revision: Option<u64>,
    interaction: &TranscriptUi,
    palette: ShellPalette,
) -> Option<Div> {
    let mut images = div().flex().flex_wrap().gap_2().min_w_0();
    let mut count = 0;
    for part in &message.parts {
        let ui::MessagePart::Attachment {
            name,
            mime,
            digest,
            bytes,
        } = part
        else {
            continue;
        };
        if !ui::previewable_image(mime, *bytes) {
            continue;
        }
        let name = crate::view::safe_text(name);
        let id = format!("focus-image-{}-{count}", message.id);
        count += 1;
        let frame = div()
            .id(id.clone())
            .scene_probe(&id)
            .debug_selector(move || id)
            .role(Role::Image)
            .aria_label(format!("Image: {name}"))
            .flex_none()
            .w(px(160.))
            .h(px(120.))
            .rounded(px(8.))
            .overflow_hidden()
            .bg(rgb(palette.recess))
            .text_color(rgb(palette.secondary_ink))
            .text_size(px(12.));
        let fallback = move || {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .px_2()
                .child(name.clone())
                .into_any_element()
        };
        let image = revision
            .and_then(|revision| state.chat.image_preview(revision, &message.id, digest))
            .and_then(|preview| match &preview.status {
                ui::ImageStatus::Ready {
                    mime: kind,
                    bytes: data,
                } if kind == mime && data.len() as u64 == *bytes => {
                    interaction.managed_image(digest, mime, data)
                }
                _ => None,
            });
        images = images.child(match image {
            Some(image) => frame.child(
                gpui::img(image)
                    .size_full()
                    .object_fit(gpui::ObjectFit::Contain)
                    .with_fallback(fallback),
            ),
            None => frame.child(fallback()),
        });
    }
    (count > 0).then_some(images)
}

fn mono_caps(text: impl Into<String>, color: u32) -> Div {
    desk::tabular(
        div()
            .font_family(desk::MONO)
            .text_size(px(11.))
            .line_height(px(16.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(color))
            .child(text.into().to_uppercase()),
    )
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn row(top_gap: f32) -> Div {
    div().relative().w_full().min_w_0().pt(px(top_gap))
}

#[derive(Clone)]
struct Reveal {
    folio: SharedString,
    seen: Rc<RefCell<HashSet<SharedString>>>,
    animate: bool,
}

impl Reveal {
    fn wrap(&self, element: Div, order: usize, last: bool) -> AnyElement {
        if !self.animate || self.seen.borrow().contains(&self.folio) {
            return element.into_any_element();
        }
        motion::count();
        let delay = order.min(STAGGER_CAP) as f32 * STAGGER_MS;
        let total = ENTRY_MS + delay;
        let seen = self.seen.clone();
        let folio = self.folio.clone();
        element
            .with_animation(
                ElementId::Name(format!("focus-enter-{}-{order}", self.folio).into()),
                gpui::Animation::new(Duration::from_millis(total as u64)),
                move |element, delta| {
                    if last && delta >= 1. {
                        seen.borrow_mut().insert(folio.clone());
                    }
                    let local = ((delta * total - delay) / ENTRY_MS).clamp(0., 1.);
                    let eased = desk::reveal(local);
                    element
                        .top(px(motion::TRAVEL * (1. - eased)))
                        .opacity(eased)
                },
            )
            .into_any_element()
    }
}

fn status_label(tool: &Tool, palette: ShellPalette) -> Div {
    let status = tool.item.status.to_ascii_lowercase();
    let (label, tone) = if tool.kind == ToolKind::Error {
        ("failed".to_owned(), desk::Status::Failed)
    } else {
        match status.as_str() {
            "completed" => ("done".to_owned(), desk::Status::Done),
            "running" | "pending" => ("running".to_owned(), desk::Status::Running),
            _ => (status, desk::Status::Quiet),
        }
    };
    desk::status_label(&label, tone, palette)
}

fn seconds(millis: u64) -> String {
    crate::view::format_tool_duration(ui::ToolTime {
        created: Some(0),
        ran: None,
        completed: Some(millis),
    })
    .unwrap_or_default()
}

#[derive(IntoElement)]
struct InkChip {
    id: SharedString,
    tool: Tool,
    title: String,
    longest: Option<u64>,
    theme: &'static str,
    scoper: Scoper,
    animate: bool,
    palette: ShellPalette,
}

impl RenderOnce for InkChip {
    fn render(self, window: &mut Window, cx: &mut gpui::App) -> impl IntoElement {
        let palette = self.palette;
        let state = window.use_keyed_state(format!("{}-open", self.id), cx, |_, _| (false, 0u32));
        let (open, generation) = *state.read(cx);
        let toggle = state.clone();
        let keyboard = state.clone();
        let mut body = Vec::new();
        if let Some(input) = &self.tool.item.input {
            body.push(Section::Plain("Arguments".into()));
            body.push(Section::Code {
                language: crate::reasoning_markdown::language_label("json"),
                text: input.clone(),
            });
        }
        if let Some(output) = &self.tool.item.output {
            body.push(Section::Plain(output.clone()));
        }
        if let Some(error) = &self.tool.item.error {
            body.push(Section::Plain(match &error.kind {
                Some(kind) => format!("Error ({kind}): {}", error.message),
                None => format!("Error: {}", error.message),
            }));
        }
        let expandable = !body.is_empty();
        let failed = self.tool.kind == ToolKind::Error;
        let label = format!(
            "{} {}, {}{}",
            self.tool.item.display_name,
            self.title,
            self.tool.item.status,
            if expandable {
                if open {
                    ", hide output"
                } else {
                    ", show output"
                }
            } else {
                ""
            }
        );
        let flip = move |cx: &mut gpui::App, state: &gpui::Entity<(bool, u32)>| {
            state.update(cx, |(open, generation), cx| {
                *open = !*open;
                *generation = generation.wrapping_add(1);
                cx.notify();
            });
        };
        let header = div()
            .scene_probe("focus-tool-chip")
            .id(format!("{}-chip", self.id))
            .debug_selector({
                let id = format!("{}-chip", self.id);
                move || id
            })
            .role(Role::Button)
            .aria_label(label)
            .when(expandable, |chip| chip.aria_expanded(open))
            .focusable()
            .tab_stop(expandable)
            .flex()
            .items_center()
            .gap_3()
            .h(px(36.))
            .px_3()
            .min_w_0()
            .rounded(px(8.))
            .bg(rgb(palette.recess))
            .border_1()
            .border_color(rgb(palette.divider))
            .when(failed, |chip| {
                chip.border_l_2().border_color(rgb(palette.danger_graphic))
            })
            .when(expandable, |chip| {
                chip.cursor_pointer().hover(move |style| {
                    style
                        .border_color(rgb(palette.subtle))
                        .shadow(desk::raised(palette))
                })
            })
            .focus_visible(move |style| style.shadow(shell::glow(palette)))
            .child(mono_caps(self.tool.family.clone(), palette.tertiary_ink).flex_none())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(desk::MONO)
                    .text_size(px(12.5))
                    .text_color(rgb(palette.ink))
                    .child(self.title.clone()),
            )
            .children(self.tool.millis.map(|millis| {
                desk::tabular(
                    div()
                        .flex_none()
                        .font_family(desk::MONO)
                        .text_size(px(11.))
                        .text_color(rgb(palette.tertiary_ink))
                        .child(seconds(millis)),
                )
            }))
            .child(status_label(&self.tool, palette))
            .on_key_down(move |event, _, cx| {
                if expandable && matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    flip(cx, &keyboard);
                    cx.stop_propagation();
                }
            })
            .on_click(move |_, _, cx| {
                if expandable {
                    flip(cx, &toggle);
                    cx.stop_propagation();
                }
            });
        let hairline =
            self.tool.millis.zip(self.longest).map(|(millis, longest)| {
                let share = (millis as f32 / longest.max(1) as f32).clamp(0.04, 1.);
                div().mx(px(8.)).h(px(1.5)).child(
                    div()
                        .h_full()
                        .w(relative(share))
                        .rounded_full()
                        .bg(rgb(if failed {
                            palette.danger_graphic
                        } else {
                            palette.success_line
                        })),
                )
            });
        let error_preview = (failed && !open)
            .then(|| self.tool.item.error.as_ref())
            .flatten()
            .map(|error| {
                let id = format!("{}-error", self.id);
                let message = match &error.kind {
                    Some(kind) => format!("{kind}: {}", error.message),
                    None => error.message.clone(),
                };
                div()
                    .debug_selector(move || id)
                    .px_3()
                    .truncate()
                    .font_family(desk::MONO)
                    .text_size(px(11.5))
                    .line_height(px(16.))
                    .text_color(rgb(palette.danger_ink))
                    .child(format!("↳ {}", crate::view::safe_text(&message)))
            });
        let id = self.id.clone();
        let output = open.then(|| {
            let sections = div()
                .debug_selector({
                    let id = format!("{id}-output");
                    move || id
                })
                .flex()
                .flex_col()
                .min_w_0()
                .gap_2()
                .pt_2()
                .overflow_hidden()
                .children(body.into_iter().enumerate().map(|(index, section)| {
                    section_element(
                        section,
                        format!("{id}-body-{index}"),
                        self.theme,
                        Some(self.scoper.nested(&index.to_string())),
                    )
                }));
            if self.animate {
                motion::count();
                sections
                    .with_animation(
                        ElementId::Name(format!("{id}-reveal-{generation}").into()),
                        gpui::Animation::new(motion::QUICK),
                        |sections, delta| {
                            let eased = desk::reveal(delta);
                            sections
                                .relative()
                                .top(px(motion::TRAVEL * (1. - eased)))
                                .opacity(eased)
                        },
                    )
                    .into_any_element()
            } else {
                sections.into_any_element()
            }
        });
        div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .w_full()
            .min_w_0()
            .child(header)
            .children(error_preview)
            .children(hairline)
            .children(output)
    }
}

fn shimmer(palette: ShellPalette, beat: Beat) -> gpui::Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let x0 = f32::from(bounds.origin.x);
            let y = f32::from(bounds.origin.y) + 9.;
            window.paint_quad(gpui::fill(
                Bounds::new(point(px(x0), px(y - 9.)), size(px(2.5), px(18.))),
                shell::alpha(palette.accent_graphic, 0.4 + 0.55 * beat.breath),
            ));
            let (left, width, band) = (x0 + 12., 196., 44.);
            window.paint_quad(
                gpui::fill(
                    Bounds::new(point(px(left), px(y - 3.)), size(px(width), px(6.))),
                    shell::alpha(palette.subtle, 0.2),
                )
                .corner_radii(px(3.)),
            );
            let travel = beat.phase / (MARCH * (DASH + GAP));
            let center = left - band + (width + 2. * band) * travel;
            for slice in 0..22 {
                let offset = -band + slice as f32 * 4.;
                let (from, to) = (
                    (center + offset).max(left),
                    (center + offset + 4.).min(left + width),
                );
                if to <= from {
                    continue;
                }
                let falloff = (1. - (offset + 2.).abs() / band).max(0.).powi(2);
                window.paint_quad(gpui::fill(
                    Bounds::new(point(px(from), px(y - 3.)), size(px(to - from), px(6.))),
                    shell::alpha(palette.accent_graphic, 0.5 * falloff),
                ));
            }
        },
    )
    .w(px(216.))
    .h(px(18.))
}

pub(super) fn compaction_divider(
    message: &ui::Message,
    compaction: &ui::Compaction,
    palette: ShellPalette,
) -> Stateful<Div> {
    let label = crate::view::compaction_summary(compaction);
    let selector = format!("focus-compaction-{}", message.id);
    let mut box_el = div()
        .id(selector.clone())
        .scene_probe("focus-compaction")
        .debug_selector(move || selector)
        .flex()
        .flex_col()
        .gap_2()
        .w_full()
        .min_w_0()
        .py_2()
        .font_family(desk::MONO)
        .text_size(px(12.))
        .line_height(px(18.))
        .text_color(rgb(palette.secondary_ink))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .w_full()
                .min_w_0()
                .child(div().flex_1().h(px(1.)).bg(rgb(palette.subtle)))
                .child(
                    div()
                        .flex_none()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .child(label),
                )
                .child(div().flex_1().h(px(1.)).bg(rgb(palette.subtle))),
        );
    if compaction.status == "completed"
        && let Some(metrics) = compaction.metrics
    {
        let saved = metrics.input_tokens.saturating_sub(metrics.retained_tokens);
        let reduction = if metrics.input_tokens > 0 {
            ((saved as f64 / metrics.input_tokens as f64) * 100.0).round() as u64
        } else {
            0
        };
        let share = (reduction as f32 / 100.0).clamp(0.0, 1.0);
        box_el = box_el
            .child(
                div()
                    .w_full()
                    .h(px(14.))
                    .rounded_full()
                    .overflow_hidden()
                    .bg(rgb(palette.subtle))
                    .child(
                        div()
                            .h_full()
                            .w(relative(share))
                            .bg(rgb(palette.secondary_ink)),
                    ),
            )
            .child(div().text_color(rgb(palette.ink)).child(format!(
                "~{} tokens removed, {reduction}% reduction",
                crate::view::compact_token_count(saved),
            )))
            .child(div().text_color(rgb(palette.tertiary_ink)).child(format!(
                "Items: {} messages compressed",
                metrics.excluded_messages
            )));
    }
    box_el
}

#[allow(clippy::too_many_arguments)]
pub fn focus_sheet(
    state: &ui::State,
    units: &[Unit],
    details_all: bool,
    details_flipped: &HashSet<String>,
    toggle_unit_details: Rc<dyn Fn(String)>,
    jump: Option<String>,
    dock: Option<AnyElement>,
    presentation: Presentation,
    palette: ShellPalette,
    animate: bool,
    submit: Rc<dyn Fn(Intent)>,
    save_attachment: Rc<dyn Fn(u64, String, String, String)>,
    interaction: &TranscriptUi,
) -> AnyElement {
    let messages = match &state.chat.transcript {
        Read::Ready(messages)
            if crate::view::displayable(&state.chat.transcript, &state.connection).is_some() =>
        {
            Some((
                messages,
                state
                    .connection
                    .revision()
                    .filter(|revision| *revision == messages.revision),
            ))
        }
        _ => None,
    };
    let has_compaction = messages
        .is_some_and(|(messages, _)| messages.value.iter().any(|msg| msg.compaction().is_some()));
    if units.is_empty() && !has_compaction && state.chat.pending_prompts(&[]).next().is_none() {
        return div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(transcript(
                state,
                presentation,
                palette,
                animate,
                submit,
                save_attachment,
                interaction,
            ))
            .child(conversation_inset().children(dock))
            .into_any_element();
    }
    interaction.begin(
        state
            .chat
            .session
            .as_ref()
            .and_then(|session| session.directory.as_deref()),
        palette.selection,
    );
    let bottom_inset = interaction.take_bottom_inset();
    let overlay = message_overlay(state, interaction, &submit, palette);
    let gates = crate::view::dockable_requests(state);
    let history = state.chat.transcript_history.as_ref().filter(|history| {
        displayed_phase(state)
            && state
                .chat
                .session
                .as_ref()
                .is_some_and(|session| session.id == history.session_id)
    });
    let records = history
        .and_then(|history| match &history.notices {
            Read::Ready(records) => Some(records.as_slice()),
            _ => None,
        })
        .unwrap_or_default();
    let scope = history.map(|history| history.session_id.as_str());
    let (values, revision, actionable) = messages
        .map_or((&[][..], 0, None), |(messages, actionable)| {
            (messages.value.as_slice(), messages.revision, actionable)
        });
    let has_older_history = state.chat.transcript_pages.as_ref().is_some_and(|history| {
        displayed_phase(state)
            && state.chat.selected_session.as_deref() == Some(&history.page.session)
            && history.page.before.is_some()
    });
    let mut list = entries(
        values,
        units,
        records,
        has_older_history,
        presentation,
        &gates,
        details_all,
        details_flipped,
    );
    let outgoing = state
        .chat
        .pending_prompts(values)
        .map(|item| ui::Message {
            id: item.id.clone(),
            text: item.text.clone(),
            delivery: item.status,
            from_user: true,
            author: String::new(),
            created: 0,
            streaming: false,
            parts: Vec::new(),
        })
        .collect::<Vec<_>>();
    list.extend(outgoing.iter().map(Entry::Prompt));
    let prompts = units
        .iter()
        .map(|unit| (unit.id.as_str(), unit))
        .collect::<std::collections::HashMap<_, _>>();
    let streaming = values
        .iter()
        .any(|message| message.streaming && !message.from_user);
    let live = liveness(animate, gates.len(), streaming);
    let reveal = Reveal {
        folio: state
            .chat
            .selected_session
            .clone()
            .unwrap_or_default()
            .into(),
        seen: interaction.revealed(),
        animate,
    };
    let longest = list
        .iter()
        .filter_map(|entry| match entry {
            Entry::Tool { tool, .. } => tool.millis,
            _ => None,
        })
        .max();
    let team = crate::view::displayable(&state.team, &state.connection);
    let captured = crate::captured_origin::current(state);
    let session_key = state
        .chat
        .selected_session
        .clone()
        .unwrap_or_else(|| "session".into());
    let theme = presentation.theme;

    let mut rows: Vec<Div> = Vec::new();
    let history_rows = older_history(state, &submit);
    if !history_rows.is_empty() {
        rows.push(row(0.).flex().flex_col().gap_2().children(history_rows));
    }
    let meta = |unit: &Unit| {
        let mut parts = Vec::new();
        if unit.steps > 0 {
            parts.push(plural(unit.steps, "step", "steps"));
        }
        if unit.tools > 0 {
            parts.push(plural(unit.tools, "tool", "tools"));
        }
        if !unit.attachments.is_empty() {
            parts.push(plural(unit.attachments.len(), "attachment", "attachments"));
        }
        if unit.status != Status::Running
            && let Some(elapsed) = crate::view::format_tool_duration(ui::ToolTime {
                created: Some(unit.started),
                ran: None,
                completed: unit.ended,
            })
        {
            parts.push(elapsed);
        }
        parts.join(" · ")
    };
    let mut gate_dock = dock;
    let stream_tail = list
        .iter()
        .rposition(|entry| matches!(entry, Entry::Reply { message, .. } if message.streaming));
    for (position, entry) in list.iter().enumerate() {
        match entry {
            Entry::Compaction {
                message,
                compaction,
            } => {
                rows.push(row(0.).child(compaction_divider(message, compaction, palette)));
            }
            Entry::Prompt(message) => {
                let scoper = Scoper::new(interaction, message.id.clone());
                let texts = prompt_texts(message);
                let unit_expanded = details_all != details_flipped.contains(&message.id);
                let meta = prompts
                    .get(message.id.as_str())
                    .filter(|_| unit_expanded)
                    .map(|unit| meta(unit))
                    .unwrap_or_default();
                let mut quote = div()
                    .id(format!("bubble-{}", message.id))
                    .role(Role::Group)
                    .aria_label("You")
                    .scene_probe("focus-prompt-text")
                    .scene_probe(&format!("focus-prompt-{}", message.id))
                    .debug_selector({
                        let id = format!("focus-prompt-{}", message.id);
                        move || id
                    })
                    .on_click(bubble_click(interaction, message.id.clone()))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .min_w_0()
                    .text_size(px(15.))
                    .line_height(px(24.))
                    .text_color(rgb(palette.ink))
                    .children(prompt_images(
                        state,
                        message,
                        actionable,
                        interaction,
                        palette,
                    ));
                for (index, text) in texts {
                    let id = format!("transcript-{revision}-{}-{index}", message.id);
                    let (markdown, links) = crate::reasoning_markdown::plain_text_links(&text);
                    let key = index.to_string();
                    let source = match message.parts.get(index) {
                        Some(ui::MessagePart::Text(original)) if original != &text => {
                            crate::view::safe_text(original)
                        }
                        _ => text.clone(),
                    };
                    quote = quote.child(TranscriptText {
                        id: id.into(),
                        scope: Some(scoper.scope(&key, &key, source, None)),
                        text: text.into(),
                        markdown,
                        links,
                    });
                }
                let attachments = attachment_controls(
                    state,
                    message,
                    actionable,
                    &save_attachment,
                    &submit,
                    palette,
                );
                let bubble = div()
                    .relative()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_start()
                    .scene_probe(&format!("user-bubble-{}", message.id))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(rgb(palette.field_edge))
                    .bg(rgb(palette.current))
                    .px_5()
                    .py_4()
                    .child(
                        div()
                            .absolute()
                            .right_0()
                            .top_2()
                            .bottom_2()
                            .w(px(2.))
                            .bg(rgb(palette.accent_graphic)),
                    )
                    .child(div().flex_1().min_w_0().child(quote.w_full()).when(
                        !attachments.is_empty(),
                        |column| {
                            column.child(div().flex().flex_wrap().gap_2().children(attachments))
                        },
                    ));
                let compact = message.text.chars().count() < 55
                    && message
                        .parts
                        .iter()
                        .all(|p| matches!(p, ui::MessagePart::Text(_)));
                rows.push(
                    row(10.).flex().justify_end().child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .w(relative(0.82))
                            .when(compact, |body| body.max_w(px(440.)))
                            .when(jump.as_ref() == Some(&message.id), |column| {
                                let scroll = interaction.scroll().clone();
                                column.child(
                                    canvas(
                                        |_, _, _| (),
                                        move |bounds, (), window, _| {
                                            let mut offset = scroll.offset();
                                            offset.y += scroll.bounds().origin.y - bounds.origin.y;
                                            scroll.set_offset(offset);
                                            window.refresh();
                                        },
                                    )
                                    .absolute()
                                    .inset_0(),
                                )
                            })
                            .child(bubble)
                            .child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .items_center()
                                    .pr_2()
                                    .pt_1()
                                    .gap_3()
                                    .when(!meta.is_empty(), |line| {
                                        let id = format!("focus-stats-{}", message.id);
                                        line.child(
                                            mono_caps(meta, palette.tertiary_ink)
                                                .debug_selector(move || id),
                                        )
                                    })
                                    .child(delivery_status_view(
                                        &message.id,
                                        message.delivery,
                                        palette,
                                        animate,
                                    )),
                            ),
                    ),
                );
            }
            Entry::Details { unit, expanded } => {
                let count = if unit.steps > 0 {
                    format!(" · {}", plural(unit.steps, "step", "steps"))
                } else {
                    String::new()
                };
                let label = format!("{} Details{count}", if *expanded { "⌄" } else { "›" });
                let unit_id = unit.id.clone();
                let toggle = toggle_unit_details.clone();
                let detail = action_button(
                    format!("atelier-details-{}", unit.id),
                    label,
                    "Toggle conversation details".into(),
                    Some(*expanded),
                    Rc::new(move || toggle(unit_id.clone())),
                )
                .scene_probe("atelier-details")
                .aria_expanded(*expanded)
                .font_family(desk::MONO)
                .text_size(px(12.))
                .px_0()
                .text_color(rgb(palette.secondary_ink))
                .hover(move |style| style.text_color(rgb(palette.current_ink)));
                rows.push(
                    row(0.)
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(detail)
                        .child(div().flex_1().h(px(1.)).bg(rgb(palette.divider)))
                        .when_some(
                            unit.shells
                                .iter()
                                .rev()
                                .find(|shell| shell.title == "Run tests"),
                            |line, check| {
                                line.child(mono_caps(
                                    format!("{} · {}", check.title, check.status),
                                    if check.status == "completed" {
                                        palette.success_ink
                                    } else if check.status == "failed" {
                                        palette.danger_ink
                                    } else {
                                        palette.secondary_ink
                                    },
                                ))
                            },
                        ),
                );
            }
            Entry::Thought {
                message,
                index,
                text,
                seconds,
            } => {
                let label = if message.streaming {
                    "Thinking"
                } else {
                    "Thought"
                };
                rows.push(
                    row(0.).child(
                        div().child(TranscriptDisclosure {
                            id: format!("reasoning-{session_key}-{}-{index}", message.id).into(),
                            summary: seconds.map_or_else(
                                || label.into(),
                                |seconds| format!("{label} · {seconds}s"),
                            ),
                            sections: vec![Section::Markdown(text.clone())],
                            reasoning: true,
                            theme,
                            initially_open: presentation.thinking,
                            scoper: Some(
                                Scoper::new(interaction, message.id.clone())
                                    .nested(&format!("r{index}")),
                            ),
                        }),
                    ),
                );
            }
            Entry::Tool {
                message,
                tool,
                lead,
            } => {
                let scoper = Scoper::new(interaction, message.id.clone())
                    .nested(&format!("t{}", tool.item.id));
                let subagent = tool.kind == ToolKind::Subagent;
                let title = match (&tool.child, team) {
                    (Some(child), Some(team)) if subagent => team
                        .children
                        .iter()
                        .find(|row| row.session_id == *child)
                        .map(|row| crate::view::safe_text(&row.title))
                        .unwrap_or_else(|| tool.label.clone()),
                    _ => tool.label.clone(),
                };
                let chip = InkChip {
                    id: format!("focus-tool-{}-{}", message.id, tool.item.id).into(),
                    tool: (**tool).clone(),
                    title,
                    longest,
                    theme,
                    scoper,
                    animate,
                    palette,
                };
                let header = lead.then(|| agent_sigil(&message.author, palette));
                rows.push(
                    row(0.).child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .min_w_0()
                            .children(header)
                            .child(
                                div()
                                    .when(subagent, |chip| {
                                        chip.pl(px(14.))
                                            .border_l_1()
                                            .border_color(rgb(palette.divider))
                                    })
                                    .child(chip),
                            ),
                    ),
                );
            }
            Entry::Reply {
                message,
                index,
                text,
                lead,
            } => {
                let scoper = Scoper::new(interaction, message.id.clone());
                let id = format!("transcript-{revision}-{}-{index}", message.id);
                let caret = (stream_tail == Some(position)).then(|| {
                    if live.stream {
                        motion::pulse(
                            ElementId::Name(format!("focus-shimmer-{}", message.id).into()),
                            None,
                            move |delta| shimmer(palette, beat(delta)),
                        )
                    } else {
                        shimmer(palette, RESTING).into_any_element()
                    }
                });
                let reply = format!("focus-reply-{}", message.id);
                rows.push(
                    row(0.).child(
                        div()
                            .id(format!("message-{}-{index}", message.id))
                            .debug_selector(move || reply)
                            .on_click(bubble_click(interaction, message.id.clone()))
                            .flex()
                            .flex_col()
                            .gap_3()
                            .min_w_0()
                            .w_full()
                            .when(*lead, |column| {
                                column.child(agent_sigil(&message.author, palette))
                            })
                            .child(
                                div()
                                    .min_w_0()
                                    .w_full()
                                    .scene_probe("focus-reply-text")
                                    .text_size(px(14.))
                                    .line_height(px(22.))
                                    .text_color(rgb(palette.ink))
                                    .child(scoped_markdown(
                                        &id,
                                        text,
                                        theme,
                                        "Assistant table",
                                        Some(&scoper.nested(&index.to_string())),
                                    )),
                            )
                            .children(caret),
                    ),
                );
            }
            Entry::Captured(message) => {
                let scoper = Scoper::new(interaction, message.id.clone());
                let disclosures = captured_disclosures(captured, message, theme, &scoper);
                if !disclosures.is_empty() {
                    let previews = captured
                        .into_iter()
                        .flat_map(|origins| &origins.groups)
                        .filter(|group| group.message == message.id)
                        .filter_map(|group| {
                            group.files.iter().find_map(|file| {
                                let patch = file.patch.as_deref()?;
                                let changes = crate::atelier::excerpt(patch);
                                if changes.is_empty() {
                                    return None;
                                }
                                let lines = changes.into_iter().map(|line| {
                                    use crate::atelier::DiffKind;
                                    let (ink, plane) = match line.kind {
                                        DiffKind::Added => {
                                            (palette.success_ink, palette.success_tonal)
                                        }
                                        DiffKind::Removed => {
                                            (palette.danger_ink, palette.danger_tonal)
                                        }
                                        DiffKind::Hunk => (palette.current_ink, palette.chrome),
                                        DiffKind::Context => {
                                            (palette.secondary_ink, palette.recess)
                                        }
                                    };
                                    div()
                                        .px_3()
                                        .truncate()
                                        .bg(rgb(plane))
                                        .text_color(rgb(ink))
                                        .child(crate::view::safe_text(&line.text))
                                });
                                Some(
                                    div()
                                        .scene_probe("focus-patch")
                                        .rounded(px(8.))
                                        .border_1()
                                        .border_color(rgb(palette.divider))
                                        .overflow_hidden()
                                        .font_family(desk::MONO)
                                        .text_size(px(12.))
                                        .line_height(px(20.))
                                        .child(
                                            div()
                                                .px_3()
                                                .py_2()
                                                .truncate()
                                                .bg(rgb(palette.sheet))
                                                .child(crate::view::safe_text(&file.path)),
                                        )
                                        .children(lines),
                                )
                            })
                        });
                    rows.push(
                        row(0.).child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .children(previews)
                                .children(disclosures),
                        ),
                    );
                }
            }
            Entry::Notice(notice) => {
                if let Some(row_view) =
                    scope.and_then(|scope| transcript_notice::Row::new(scope, notice))
                {
                    rows.push(row(0.).child(div().child(row_view)));
                }
            }
            Entry::Gate { request, first } => {
                let kind = crate::view::request_kind_label(&request.kind);
                let card = first.then(|| gate_dock.take()).flatten();
                let body = match card {
                    Some(card) => gate_card(card, &request.id, live.gate, palette),
                    None => div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(mono_caps(format!("Needs you · {kind}"), palette.danger_ink))
                        .child(
                            div()
                                .text_size(px(14.))
                                .line_height(px(20.))
                                .text_color(rgb(palette.ink))
                                .child(crate::view::safe_text(&request.title)),
                        )
                        .into_any_element(),
                };
                rows.push(row(4.).child(div().min_w_0().child(body)));
            }
        }
    }
    if let Some(card) = gate_dock {
        rows.push(row(4.).child(div().min_w_0().child(card)));
    }
    let count = rows.len();
    let manuscript = div()
        .relative()
        .flex()
        .flex_col()
        .gap(px(18.))
        .w_full()
        .min_w_0()
        .pt_3()
        .text_size(px(14.))
        .line_height(px(22.))
        .debug_selector(|| "focus-manuscript".into())
        .scene_probe("focus-manuscript")
        .children(
            rows.into_iter()
                .enumerate()
                .map(|(order, row)| reveal.wrap(row, order, order + 1 == count)),
        );
    div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(
            div()
                .id("transcript")
                .scene_probe("transcript-scroll")
                .role(Role::Group)
                .aria_label("Focus")
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .track_scroll(interaction.scroll())
                .overflow_y_scroll()
                .child(
                    conversation_inset()
                        .px(px(super::FOCUS_INSET))
                        .child(manuscript)
                        .child(div().flex_none().h(px(bottom_inset + 24.)))
                        .child(tracker(interaction)),
                ),
        )
        .children(overlay)
        .children(feedback_view(interaction, palette))
        .into_any_element()
}

fn gate_card(card: AnyElement, id: &str, breathe: bool, palette: ShellPalette) -> AnyElement {
    let frame = div()
        .debug_selector({
            let id = format!("focus-gate-card-{id}");
            move || id
        })
        .rounded(px(10.))
        .border_1()
        .bg(rgb(palette.sheet))
        .child(card);
    let glow = move |frame: Div, breath: f32| {
        frame
            .border_color(rgb(shell::gate_edge(palette, breath)))
            .shadow(shell::gate_glow(palette.danger_graphic, breath))
    };
    if breathe {
        motion::pulse_sheet(
            frame,
            ElementId::Name(format!("focus-gate-{id}").into()),
            move |frame, delta| glow(frame, motion::breath(delta)),
        )
    } else {
        glow(frame, shell::GATE_REST_BREATH).into_any_element()
    }
}

fn agent_sigil(author: &str, palette: ShellPalette) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .h(px(24.))
        .scene_probe("reading-mark")
        .child(shell::brand_mark(20., palette))
        .child(
            div()
                .text_size(px(17.))
                .font_weight(FontWeight::SEMIBOLD)
                .child("YCoding"),
        )
        .when(
            !author.trim().is_empty() && !author.eq_ignore_ascii_case("YCoding"),
            |line| {
                line.child(
                    shell::mono()
                        .text_color(rgb(palette.secondary_ink))
                        .text_size(px(12.))
                        .child(format!(" /  {}", crate::view::safe_text(author))),
                )
            },
        )
}

pub fn gate_decision(
    id: String,
    label: &str,
    hint: Option<&str>,
    palette: ShellPalette,
    activate: Rc<dyn Fn()>,
) -> Stateful<Div> {
    let negative = ["Deny", "Reject", "Dismiss"]
        .iter()
        .any(|word| label.starts_with(word))
        || label == "Stop";
    let name = match hint {
        Some(hint) => format!("{label} ({hint})"),
        None => label.to_owned(),
    };
    let primary = label == "Allow once";
    super::action_button_with_body(
        id,
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .children(hint.map(|hint| {
                div()
                    .text_color(rgb(if primary {
                        palette.on_accent
                    } else {
                        palette.tertiary_ink
                    }))
                    .child(format!("[{hint}]"))
            }))
            .child(label.to_owned()),
        name,
        None,
        activate,
    )
    .flex()
    .flex_none()
    .items_center()
    .h(px(28.))
    .px_2()
    .py_0()
    .rounded(px(6.))
    .font_family(desk::MONO)
    .text_size(px(11.))
    .font_weight(if primary {
        FontWeight::BOLD
    } else {
        FontWeight::NORMAL
    })
    .text_color(rgb(if negative {
        palette.danger_ink
    } else if primary {
        palette.on_accent
    } else {
        palette.ink
    }))
    .border_1()
    .border_color(rgb(if primary {
        palette.accent_solid
    } else {
        palette.field_edge
    }))
    .when(primary, |button| button.bg(rgb(palette.accent_solid)))
    .hover(move |style| style.border_color(rgb(palette.focus)))
    .focus_visible(move |style| style.shadow(shell::glow(palette)))
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        pub(super) static PROJECTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    fn tool_message(status: &str, name: &str, input: &str) -> ui::Message {
        ui::Message {
            id: format!("msg_{name}"),
            text: String::new(),
            author: "Agent".into(),
            delivery: ui::DeliveryStatus::Read,
            from_user: false,
            streaming: false,
            created: 1,
            parts: vec![ui::MessagePart::Tool {
                id: format!("call_{name}"),
                name: name.into(),
                status: status.into(),
                input: input.into(),
                content: vec![],
                executed: None,
                time: ui::ToolTime::default(),
                structured: None,
                result: None,
                error: None,
            }],
        }
    }

    #[test]
    fn live_label_uses_the_newest_active_tool_without_rebuilding_the_transcript() {
        let mut messages = vec![
            tool_message("running", "mcp__docs__lookup", "{}"),
            tool_message("pending", "read", r#"{"path":"src/lib.rs"}"#),
            tool_message("completed", "shell", r#"{"command":"cargo check"}"#),
        ];
        PROJECTIONS.set(0);
        assert_eq!(running_tool(&messages).as_deref(), Some("src/lib.rs"));
        messages[1]
            .parts
            .extend(tool_message("running", "search", r#"{"query":"token=example"}"#).parts);
        assert_eq!(running_tool(&messages).as_deref(), Some("token=[REDACTED]"));
        messages[1].from_user = true;
        assert_eq!(running_tool(&messages).as_deref(), Some("docs / lookup"));
        assert_eq!(running_tool(&messages[1..]), None);
        assert_eq!(
            PROJECTIONS.get(),
            0,
            "the live row needs no transcript projection"
        );
    }

    #[test]
    fn prompt_texts_hide_only_attached_image_markers_for_display() {
        let text = "[Image 7] compare [Image 2] with [Image 1] and [Image 8]";
        let mut message = ui::Message {
            id: "msg".into(),
            text: text.into(),
            author: "You".into(),
            delivery: ui::DeliveryStatus::Sent,
            from_user: true,
            streaming: false,
            created: 1,
            parts: vec![ui::MessagePart::Text(text.into())],
        };
        for (name, mime) in [
            ("Image 2.png", "image/png"),
            ("Image 7.png", "image/png"),
            ("Image 8.png", "text/plain"),
            ("other.png", "image/png"),
        ] {
            message.parts.push(ui::MessagePart::Attachment {
                name: name.into(),
                mime: mime.into(),
                digest: name.into(),
                bytes: 60,
            });
        }
        assert_eq!(
            prompt_texts(&message),
            vec![(0, "compare with [Image 1] and [Image 8]".into())]
        );
        assert_eq!(message.text, text);
        message.parts.truncate(1);
        assert_eq!(prompt_texts(&message), vec![(0, text.into())]);
        for (name, mime) in [
            ("notes.txt", "text/plain"),
            ("clipboard.png", "image/png"),
            ("shot.jpg", "image/jpeg"),
        ] {
            message.parts.push(ui::MessagePart::Attachment {
                name: name.into(),
                mime: mime.into(),
                digest: name.into(),
                bytes: 60,
            });
        }
        message.parts[0] = ui::MessagePart::Text("[Image 1] [Image 2] Compare [Image 3]".into());
        assert_eq!(
            prompt_texts(&message),
            vec![(0, "Compare [Image 3]".into())]
        );
        message.parts[0] = ui::MessagePart::Text("[Image 1] [Image 1]".into());
        assert_eq!(
            prompt_texts(&message),
            vec![(0, "[Image 1] [Image 1]".into())]
        );
        message.parts[0] = ui::MessagePart::Text("[Image 1] [Image 2]".into());
        assert!(prompt_texts(&message).is_empty());
    }

    #[test]
    fn a_pending_gate_breathes_only_with_animation_and_an_idle_folio_requests_no_frame() {
        let palette = crate::presentation::shell_palette("dark", true);
        let frame = |animate: bool, gates: usize| {
            let live = liveness(animate, gates, false);
            motion::begin_frame();
            if gates > 0 {
                let _ = gate_card(div().into_any_element(), "req", live.gate, palette);
            }
            (motion::running(), motion::pulsing())
        };
        assert_eq!(frame(true, 1), (1, 1));
        assert_eq!(frame(false, 1), (0, 0));
        assert_eq!(frame(true, 0), (0, 0));
        assert_eq!(frame(false, 0), (0, 0));
    }

    #[test]
    fn a_revealed_folio_never_animates_its_entry_again() {
        let seen = Rc::new(RefCell::new(HashSet::new()));
        let reveal = Reveal {
            folio: "unit".into(),
            seen: seen.clone(),
            animate: true,
        };
        motion::begin_frame();
        let _ = reveal.wrap(div(), 0, true);
        assert_eq!(motion::running(), 1);
        seen.borrow_mut().insert("unit".into());
        motion::begin_frame();
        let _ = reveal.wrap(div(), 0, true);
        let _ = Reveal {
            animate: false,
            ..reveal
        }
        .wrap(div(), 1, true);
        assert_eq!(motion::running(), 0);
    }
}
