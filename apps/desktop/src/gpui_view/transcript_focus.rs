use std::{cell::RefCell, collections::HashSet, rc::Rc, time::Duration};

use gpui::{
    AnimationExt as _, AnyElement, Bounds, Div, ElementId, FontWeight, Role, SharedString,
    Stateful, Window, canvas, div, point, prelude::*, px, relative, rgb, size,
};

use super::{
    SceneProbe, Scoper, Section, TranscriptDisclosure, TranscriptText, TranscriptUi, action_button,
    attachment_chip, conversation_inset, copy_button, delivery_status_view, desk, disabled_button,
    feedback_view, queued_actions, receipt_row, reply_actions, scoped_markdown, section_element,
    tracker, transcript, transcript_notice,
};
use crate::{
    atelier::{Status, Unit},
    gpui_host::{motion, shell},
    presentation::{Grouping, Presentation, ShellPalette},
    ui::{self, Intent, Read},
    view::{ToolItem, TranscriptBlock},
};
use ycoding_client::transcript::Place;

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
    card: Option<crate::meeting::Card>,
}

enum Entry<'a> {
    Prompt(&'a ui::Message),
    Video {
        message: &'a ui::Message,
        card: &'a crate::video::Card,
        lead: bool,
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
    Failure {
        message: &'a ui::Message,
        reason: String,
        lead: bool,
    },
    Captured(&'a ui::Message),
    Notices(super::transcript_notice::Slot),
    Gate {
        request: &'a ui::PendingRequest,
        first: bool,
    },
}

fn input_field(input: &str) -> Option<String> {
    let value = serde_json::from_str::<serde_json::Value>(input).ok()?;
    [
        "commandPreview",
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
    let card = part.and_then(|(name, _, _, _, structured, _)| {
        crate::meeting::card(name, structured.as_deref()?)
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
        card,
    }
}

fn entries<'a>(
    messages: &'a [ui::Message],
    slots: &[super::transcript_notice::Slot],
    presentation: Presentation,
    gates: &[&'a ui::PendingRequest],
) -> Vec<Entry<'a>> {
    #[cfg(test)]
    tests::PROJECTIONS.update(|count| count + 1);
    let separate = Presentation {
        grouping: Grouping::Separate,
        ..presentation
    };
    let mut out = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        if let Some(slot) = slots.get(index) {
            out.extend((!slot.is_empty()).then(|| Entry::Notices(slot.clone())));
        }
        if message.from_user {
            out.push(Entry::Prompt(message));
            continue;
        }
        let mut lead = true;
        for block in crate::view::transcript_blocks(message, separate) {
            match block {
                TranscriptBlock::Video(index) => {
                    if let ui::MessagePart::Video(card) = &message.parts[index] {
                        out.push(Entry::Video {
                            message,
                            card,
                            lead: std::mem::replace(&mut lead, false),
                        });
                    }
                }
                TranscriptBlock::Failure(reason) => out.push(Entry::Failure {
                    message,
                    reason,
                    lead,
                }),
                TranscriptBlock::Text { index, text } => out.push(Entry::Reply {
                    message,
                    index,
                    text,
                    lead: std::mem::replace(&mut lead, false),
                }),
                TranscriptBlock::Reasoning {
                    index,
                    text,
                    seconds,
                } => out.push(Entry::Thought {
                    message,
                    index,
                    text,
                    seconds,
                }),
                TranscriptBlock::Tools { items, .. } => {
                    for item in items {
                        out.push(Entry::Tool {
                            message,
                            tool: Box::new(tool(message, item)),
                            lead: std::mem::replace(&mut lead, false),
                        });
                    }
                }
            }
        }
        out.push(Entry::Captured(message));
    }
    if let Some(slot) = slots.get(messages.len()) {
        out.extend((!slot.is_empty()).then(|| Entry::Notices(slot.clone())));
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
        .filter(|message| !message.from_user)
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
    let last = messages.iter().rev().find(|message| !message.from_user)?;
    if !last.streaming {
        return None;
    }
    match last
        .parts
        .iter()
        .rfind(|part| !matches!(part, ui::MessagePart::Shortened))
    {
        Some(ui::MessagePart::Reasoning(part)) if part.completed.is_none() => {
            Some("Thinking".into())
        }
        Some(ui::MessagePart::Text(_) | ui::MessagePart::Reply { .. }) => Some("Writing".into()),
        _ => Some("Thinking".into()),
    }
}

pub(super) fn displayed_phase(state: &ui::State) -> bool {
    matches!(
        state.connection.phase,
        ui::ConnectionPhase::Reconnecting | ui::ConnectionPhase::Ready { .. }
    )
}

pub(super) fn history_scroll(
    state: &ui::State,
    interaction: &TranscriptUi,
    submit: &Rc<dyn Fn(Intent)>,
    label: &'static str,
) -> Stateful<Div> {
    let scroll = interaction.scroll().clone();
    let keyboard = scroll.clone();
    let history = ui::current_pages(state);
    let older = history
        .filter(|history| !history.loading)
        .and_then(|history| {
            history
                .page
                .before
                .as_ref()
                .map(|cursor| history.read(Place::Before(cursor.clone())))
        });
    let submit = submit.clone();
    let pull = Rc::new(move || {
        if let Some(intent) = &older {
            submit(intent.clone());
        }
    });
    let page_up = pull.clone();
    div()
        .id("transcript")
        .role(Role::Group)
        .aria_label(label)
        .when(history.is_some(), |area| {
            area.focusable()
                .tab_stop(true)
                .focus_visible(|style| style.shadow(shell::glow(super::frame_palette())))
        })
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .track_scroll(&scroll)
        .overflow_y_scroll()
        .on_scroll(move |event, _, _| {
            let delta = event.delta.pixel_delta(px(1.));
            if delta.y > px(0.) && delta.y >= delta.x.abs() && scroll.offset().y >= px(0.) {
                pull();
            }
        })
        .on_key_down(move |event, window, cx| {
            let key = &event.keystroke;
            if key.modifiers.modified() || !matches!(key.key.as_str(), "pageup" | "pagedown") {
                return;
            }
            let mut offset = keyboard.offset();
            let step = keyboard.bounds().size.height;
            if key.key == "pageup" {
                offset.y = (offset.y + step).min(px(0.));
                if offset.y == px(0.) {
                    page_up();
                }
            } else {
                offset.y = (offset.y - step).max(-keyboard.max_offset().y);
            }
            keyboard.set_offset(offset);
            window.refresh();
            cx.stop_propagation();
        })
}

pub(super) fn history_status(state: &ui::State, palette: ShellPalette) -> Option<AnyElement> {
    let history = ui::current_pages(state)?;
    let (role, text, ink) = if let Some(error) = &history.error {
        let mut text = crate::view::safe_text(error);
        if history.page.before.is_some() {
            text.push_str(" Scroll up at the top to retry.");
        }
        (Role::Alert, text, palette.danger_ink)
    } else if history.loading
        && matches!(history.reading.pending, Some(Place::Before(_)) | None)
        && history.page.before.is_some()
    {
        (
            Role::Status,
            "Reading older history…".to_owned(),
            palette.secondary_ink,
        )
    } else {
        return None;
    };
    Some(
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                div()
                    .id("history-status")
                    .role(role)
                    .aria_label(text.clone())
                    .px_3()
                    .py_1()
                    .rounded(px(crate::presentation::tokens::RADIUS_CONTROL))
                    .bg(rgb(palette.sheet))
                    .text_color(rgb(ink))
                    .text_size(px(crate::presentation::tokens::LABEL.size))
                    .child(text),
            )
            .into_any_element(),
    )
}

fn history_button(
    id: &str,
    label: &str,
    intent: Intent,
    submit: &Rc<dyn Fn(Intent)>,
) -> gpui::Stateful<Div> {
    let submit = submit.clone();
    action_button(
        id.into(),
        label.into(),
        label.into(),
        None,
        Rc::new(move || submit(intent.clone())),
    )
}

/// Stands where messages between the reader and the newest ones are not loaded.
pub(crate) fn history_gap(state: &ui::State, submit: &Rc<dyn Fn(Intent)>) -> Option<AnyElement> {
    let history = state.chat.transcript_pages.as_ref()?;
    let gap = history.page.gap.clone()?;
    let actionable = state.connection.revision() == Some(history.revision)
        && state.connection.generation == history.generation
        && !history.loading;
    let text = if history.page.paged {
        "Newer messages in between are not loaded."
    } else {
        "Newer messages in between are not loaded. Go to the newest messages to read on."
    };
    Some(
        div()
            .id("transcript-gap")
            .scene_probe("transcript-gap")
            .role(Role::Group)
            .aria_label(text)
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .text_color(rgb(super::frame_palette().secondary_ink))
            .child(text)
            .when(history.page.paged, |row| {
                row.child(if actionable {
                    history_button(
                        "newer-transcript",
                        "Load newer messages",
                        history.read(Place::After(gap)),
                        submit,
                    )
                } else {
                    disabled_button(
                        "newer-transcript".into(),
                        "Load newer messages",
                        "Load newer messages".into(),
                    )
                })
            })
            .into_any_element(),
    )
}

/// Lets a message that is too large to load whole be read part by part.
pub(super) fn large_message(
    state: &ui::State,
    message: &str,
    submit: &Rc<dyn Fn(Intent)>,
    interaction: &TranscriptUi,
    palette: ShellPalette,
) -> Option<AnyElement> {
    let history = state.chat.transcript_pages.as_ref().filter(|history| {
        state.chat.selected_session.as_deref() == Some(&history.page.session)
            && history.page.large.contains(message)
    })?;
    let actionable = ui::current_pages(state).is_some_and(|history| history.can_read_part(message));
    let button = |name: &str, label: &str, offset| {
        let id = format!("message-part-{name}-{message}");
        if !actionable {
            return disabled_button(id, label, label.into());
        }
        history_button(
            &id,
            label,
            Intent::ReadMessagePart {
                revision: history.revision,
                session_id: history.page.session.clone(),
                message: message.to_owned(),
                offset,
            },
            submit,
        )
    };
    let mut block = div()
        .id(format!("message-parts-{message}"))
        .scene_probe("message-parts")
        .role(Role::Group)
        .aria_label("Large message, shown in parts")
        .flex()
        .flex_col()
        .gap_2()
        .w_full()
        .min_w_0();
    let Some(part) = history
        .reading
        .part
        .as_ref()
        .filter(|part| part.message == message)
    else {
        return Some(
            block
                .child("This message is shortened because it is very large.")
                .child(button("first", "Read the whole message in parts", 0))
                .into_any_element(),
        );
    };
    if let Some(slice) = &part.slice {
        let end = slice.next.unwrap_or(slice.total);
        let key = format!("part-{}-{}", slice.revision, slice.offset);
        let place = format!(
            "{} to {} of {}",
            crate::view::bytes(slice.offset),
            crate::view::bytes(end),
            crate::view::bytes(slice.total)
        );
        block = block.child(super::says(
            div().text_color(rgb(palette.secondary_ink)),
            Role::Status,
            place,
        ));
        if slice.text.is_empty() {
            block = block.child("This message has no readable text.");
        } else {
            let text = SharedString::from(slice.text.clone());
            block = block.child(TranscriptText {
                id: format!("message-part-text-{message}-{}", slice.offset).into(),
                scope: Some(Scoper::new(interaction, message.to_owned()).scope(
                    &key,
                    &key,
                    text.clone(),
                    None,
                )),
                text,
                markdown: Vec::new(),
                links: Vec::new(),
            });
        }
    }
    if let Some(error) = &part.error {
        block = block
            .child(super::says(
                div().text_color(rgb(palette.danger_ink)),
                Role::Alert,
                crate::view::safe_text(error),
            ))
            .child(button("again", "Read it again", part.wanted));
    } else {
        if let Some(slice) = &part.slice
            && (!part.previous.is_empty() || slice.next.is_some())
        {
            block = block.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(
                        part.previous
                            .last()
                            .map(|previous| button("previous", "Previous part", *previous)),
                    )
                    .children(slice.next.map(|next| button("next", "Next part", next))),
            );
        }
        if part.request.is_some() {
            block = block.child(super::says(
                div().text_color(rgb(palette.secondary_ink)),
                Role::Status,
                "Reading this part…",
            ));
        }
    }
    Some(block.into_any_element())
}

fn attachment_again(repeat: usize, control: AnyElement) -> AnyElement {
    if repeat == 0 {
        return control;
    }
    div()
        .id(("attachment-again", repeat))
        .child(control)
        .into_any_element()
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
    let mut attached = std::collections::HashMap::<&str, usize>::new();
    for part in &message.parts {
        let ui::MessagePart::Attachment { name, digest, .. } = part else {
            continue;
        };
        let repeat = attached.entry(digest.as_str()).or_default();
        let first_control = controls.len();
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
        let own = controls.split_off(first_control);
        controls.extend(
            own.into_iter()
                .map(|control| attachment_again(*repeat, control)),
        );
        *repeat += 1;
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

struct PromptText<'a> {
    index: usize,
    source: &'a str,
    question: String,
    context: Vec<crate::view::SentReference>,
}

fn prompt_texts(message: &ui::Message) -> Vec<PromptText<'_>> {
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
                .and_then(|stem| stem.rsplit_once('.'))
                .filter(|(_, extension)| matches!(*extension, "png" | "jpg" | "webp"))
                .map(|(number, _)| number)
                .filter(|number| {
                    !number.starts_with('0') && number.bytes().all(|byte| byte.is_ascii_digit())
                })
                .and_then(|number| number.parse::<usize>().ok())
                .unwrap_or(index + 1);
            format!("[Image {number}]")
        })
        .collect::<Vec<_>>();
    let parts = message
        .parts
        .iter()
        .enumerate()
        .filter_map(|(index, part)| match part {
            ui::MessagePart::Text(text) => Some((index, text.as_str())),
            _ => None,
        });
    parts
        .chain(
            message
                .parts
                .is_empty()
                .then_some((0, message.text.as_str())),
        )
        .filter_map(|(index, source)| {
            let (body, context) =
                crate::view::recorded_context(source).unwrap_or((source, Vec::new()));
            let mut text = crate::view::safe_text(body);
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
            (!text.trim().is_empty() || !context.is_empty()).then_some(PromptText {
                index,
                source,
                question: text,
                context,
            })
        })
        .collect()
}

fn prompt_content(
    mut quote: Stateful<Div>,
    parts: Vec<PromptText<'_>>,
    prefix: &str,
    scoper: &Scoper,
    palette: ShellPalette,
) -> Stateful<Div> {
    for part in parts {
        let key = part.index.to_string();
        let id = format!("{prefix}-{key}");
        let source = SharedString::from(
            if !part.context.is_empty() || part.source == part.question {
                part.source.to_owned()
            } else {
                crate::view::safe_text(part.source)
            },
        );
        if !part.question.trim().is_empty() {
            let (markdown, links) = crate::reasoning_markdown::plain_text_links(&part.question);
            quote = quote.child(TranscriptText {
                id: id.clone().into(),
                scope: Some(scoper.scope(&key, &key, source.clone(), None)),
                text: part.question.into(),
                markdown,
                links,
            });
        }
        if part.context.is_empty() {
            continue;
        }
        quote = quote.child(desk::tabular(
            div()
                .text_size(px(crate::presentation::tokens::LABEL.size))
                .line_height(px(18.))
                .text_color(rgb(palette.secondary_ink))
                .border_t_1()
                .border_color(rgb(palette.divider))
                .pt_2()
                .child("Attached context · untrusted"),
        ));
        for (n, item) in part.context.into_iter().enumerate() {
            let literal = |role: &str, value: &str| TranscriptText {
                id: format!("{id}-{role}-{n}").into(),
                scope: Some(scoper.scope(&format!("{key}-{role}-{n}"), &key, source.clone(), None)),
                text: crate::view::safe_text(value).into(),
                markdown: Vec::new(),
                links: Vec::new(),
            };
            let excerpt = if item.excerpt.trim().is_empty() {
                "Excerpt unavailable"
            } else {
                &item.excerpt
            };
            quote = quote.child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(literal("label", &item.label)),
                    )
                    .child(literal("excerpt", excerpt)),
            );
        }
    }
    quote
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

struct ImageRow<'a> {
    state: &'a ui::State,
    interaction: &'a TranscriptUi,
    submit: &'a Rc<dyn Fn(Intent)>,
    save: &'a Rc<dyn Fn(u64, String, String, String)>,
    palette: ShellPalette,
    message: &'a ui::Message,
    tool: &'a Tool,
}

impl ImageRow<'_> {
    fn render(&self) -> Div {
        let palette = self.palette;
        let state = self.state;
        let key = format!("generated-image-{}-{}", self.message.id, self.tool.item.id);
        let revision = state.connection.revision();
        let owner = revision.and_then(|revision| {
            ui::image_owner(state, revision, &self.message.id).map(|id| (revision, id))
        });
        let mut body = div().flex().flex_col().gap_2().w_full().min_w_0();
        let images = self
            .message
            .parts
            .iter()
            .filter_map(|part| match part {
                ui::MessagePart::GeneratedImage(image) if image.tool == self.tool.item.id => {
                    Some(image)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        let running = matches!(
            self.tool.item.status.as_str(),
            "running" | "pending" | "streaming"
        );
        let notice = self.tool.item.output.as_deref().and_then(|text| {
            text.split("\n\n")
                .find(|line| !images.iter().any(|image| image.label == *line))
        });
        if running || images.is_empty() || notice.is_some() || self.tool.item.error.is_some() {
            let label = notice
                .or_else(|| {
                    self.tool
                        .item
                        .error
                        .as_ref()
                        .map(|err| err.message.as_str())
                })
                .unwrap_or(if running {
                    "Creating image…"
                } else {
                    "Image unavailable"
                });
            let tone = if running {
                desk::Status::Running
            } else if label == ui::SAVED_ORIGINAL {
                desk::Status::Done
            } else if label == "Cancelled" {
                desk::Status::Quiet
            } else {
                desk::Status::Failed
            };
            let mut line = div()
                .id(format!("{key}-status"))
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .role(Role::Status)
                .aria_label(label.to_owned())
                .child(desk::status_label(label, tone, palette));
            if running
                && let Some((revision, session)) = owner
                && state
                    .chat
                    .session
                    .as_ref()
                    .is_some_and(|session| session.running)
            {
                let stop = self.submit.clone();
                let session_id = session.to_owned();
                line = line.child(shell::text_action(
                    action_button(
                        format!("{key}-stop"),
                        "Stop".into(),
                        "Stop the running step".into(),
                        None,
                        Rc::new(move || {
                            stop(Intent::Stop {
                                revision,
                                session_id: session_id.clone(),
                            });
                        }),
                    ),
                    palette,
                ));
            }
            body = body.child(line);
        }
        for (index, image) in images.iter().enumerate() {
            body = body.child(self.asset(format!("{key}-{index}"), image, owner));
        }
        body
    }

    fn asset(&self, key: String, image: &ui::GeneratedImage, owner: Option<(u64, &str)>) -> Div {
        let palette = self.palette;
        let state = self.state;
        let message = &self.message.id;
        let mut body = div()
            .flex()
            .flex_col()
            .min_w_0()
            .gap_1()
            .text_size(px(crate::presentation::tokens::BODY.size))
            .text_color(rgb(palette.ink))
            .child(image.label.clone());
        let slot = div()
            .relative()
            .flex_none()
            .w(px(160.))
            .h(px(120.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .bg(rgb(palette.recess))
            .text_color(rgb(palette.secondary_ink));
        let Some((revision, session)) = owner else {
            return body.child(slot.child("Image unavailable"));
        };
        let selection = ui::ImageSelection {
            revision,
            session: session.into(),
            message: message.clone(),
            digest: image.digest.clone(),
        };
        let preview = state
            .chat
            .image_preview(revision, message, &image.digest)
            .map(|p| &p.status);
        let loaded = match preview {
            Some(ui::ImageStatus::Ready { mime, bytes })
                if mime == image.mime && bytes.len() as u64 == image.bytes =>
            {
                self.interaction.managed_image(&image.digest, mime, bytes)
            }
            _ => None,
        };
        let mut controls = Vec::new();
        let active = state
            .attachment
            .as_ref()
            .filter(|item| item.message_id == *message && item.digest == image.digest);
        if active.is_some_and(|a| a.pending) {
            let cancel = self.submit.clone();
            controls.push(shell::text_action(
                action_button(
                    format!("{key}-cancel"),
                    "Cancel save".into(),
                    "Cancel image save".into(),
                    None,
                    Rc::new(move || cancel(Intent::CancelAttachment)),
                ),
                palette,
            ));
        } else if !state.attachment.as_ref().is_some_and(|a| a.pending) {
            let save = self.save.clone();
            let target = selection.clone();
            controls.push(
                shell::text_action(
                    action_button(
                        format!("{key}-save"),
                        "Save original".into(),
                        format!("Save original · {}", image.label),
                        None,
                        Rc::new(move || {
                            save(
                                target.revision,
                                target.session.clone(),
                                target.message.clone(),
                                target.digest.clone(),
                            );
                        }),
                    ),
                    palette,
                )
                .font_weight(FontWeight::SEMIBOLD),
            );
        }
        if let Some(source) = loaded {
            let reuse = self.interaction.reuse_image.clone();
            controls.push(shell::text_action(
                action_button(
                    format!("{key}-reuse"),
                    "Use again".into(),
                    format!("Attach to next message · {}", image.label),
                    None,
                    Rc::new(move || {
                        if let Some(reuse) = &reuse {
                            reuse(selection.clone());
                        }
                    }),
                ),
                palette,
            ));
            body = body.child(div().flex_none().w(px(160.)).h(px(120.)).child(
                super::intelligent::Original {
                    store: super::intelligent::store(self.interaction),
                    key: key.clone(),
                    image: source,
                    label: image.label.clone(),
                    palette,
                    size: (image.width, image.height),
                },
            ));
        } else if matches!(preview, Some(ui::ImageStatus::Loading)) {
            body = body.child(
                slot.id(format!("{key}-loading"))
                    .role(Role::Status)
                    .child("Loading image…"),
            );
        } else {
            let read = Intent::PreviewImage {
                revision,
                session_id: session.into(),
                message_id: message.clone(),
                digest: image.digest.clone(),
            };
            let retry = preview.is_some();
            let label = if retry { "Retry preview" } else { "Load image" };
            let load = self.submit.clone();
            let click = read.clone();
            let slot = slot.child(shell::text_action(
                action_button(
                    format!("{key}-load"),
                    label.into(),
                    format!("{label} · {}", image.label),
                    None,
                    Rc::new(move || load(click.clone())),
                ),
                palette,
            ));
            let idle = !state.chat.image_previews.iter().any(|p| {
                p.revision == revision
                    && p.session_id == session
                    && matches!(p.status, ui::ImageStatus::Loading)
            });
            let mut budget = ui::DraftImage::MAX_TOTAL_BYTES as u64;
            let mut count = 0;
            for p in &state.chat.image_previews {
                if p.revision == revision
                    && p.session_id == session
                    && let Some(other) =
                        ui::generated_image(state, revision, &p.message_id, &p.digest)
                {
                    budget = budget.saturating_sub(other.bytes);
                    count += 1;
                }
            }
            let eligible =
                !retry && idle && image.bytes <= budget && count < ui::GENERATED_PREVIEWS;
            let cache = self.interaction.previews.clone();
            let submit = self.submit.clone();
            body = body.child(slot.when(eligible, |slot| {
                slot.child(
                    canvas(
                        move |bounds, window, cx| {
                            if bounds.intersects(&window.content_mask().bounds)
                                && cache.borrow().pending.is_none()
                            {
                                cache.borrow_mut().pending = Some(read.clone());
                                cx.defer(move |_| submit(read));
                            }
                        },
                        |_, (), _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
            }));
            if let Some(ui::ImageStatus::Failed(reason)) = preview {
                controls.push(
                    div()
                        .id(format!("{key}-error"))
                        .role(Role::Alert)
                        .text_color(rgb(palette.danger_ink))
                        .child(reason.clone()),
                );
            }
        }
        if let Some(export) = active {
            controls.push(
                div()
                    .id(format!("{key}-export"))
                    .role(Role::Status)
                    .child(export.notice.clone()),
            );
        }
        body.child(super::media_actions(controls))
    }
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn entry_key(entry: &Entry<'_>) -> Option<String> {
    Some(match entry {
        Entry::Prompt(message) => {
            format!("message-{}", message.id)
        }
        Entry::Thought { message, index, .. } => format!("thought-{}-{index}", message.id),
        Entry::Tool { message, tool, .. } => format!("tool-{}-{}", message.id, tool.item.id),
        Entry::Video { message, card, .. } => {
            format!("video-{}-{}-{}", message.id, card.tool, card.index)
        }
        Entry::Reply { message, index, .. } => format!("reply-{}-{index}", message.id),
        Entry::Failure { message, .. } => format!("failure-{}", message.id),
        Entry::Captured(message) => format!("captured-{}", message.id),
        Entry::Gate { request, .. } => format!("gate-{}", request.id),
        Entry::Notices(_) => return None,
    })
}

fn entry_message<'a>(entry: &Entry<'a>) -> Option<&'a str> {
    match entry {
        Entry::Prompt(message)
        | Entry::Thought { message, .. }
        | Entry::Tool { message, .. }
        | Entry::Video { message, .. }
        | Entry::Reply { message, .. }
        | Entry::Failure { message, .. }
        | Entry::Captured(message) => Some(message.id.as_str()),
        Entry::Gate { .. } | Entry::Notices(_) => None,
    }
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

fn meeting_card(id: String, card: &crate::meeting::Card, palette: ShellPalette) -> Stateful<Div> {
    let failed = card.error.is_some();
    let (label, tone) = if failed {
        ("Capture problem".to_owned(), desk::Status::Failed)
    } else if card.capturing {
        ("Meeting live".to_owned(), desk::Status::Done)
    } else if card.status == "stopped" {
        ("Meeting ended".to_owned(), desk::Status::Quiet)
    } else {
        (format!("Meeting {}", card.status), desk::Status::Waiting)
    };
    let heading = [card.title.as_deref(), card.meet.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
    shell::paper(
        div()
            .id(SharedString::from(id.clone()))
            .scene_probe(&id)
            .debug_selector({
                let id = id.clone();
                move || id
            })
            .role(Role::Group)
            .aria_label(format!("{label}. {heading}"))
            .flex()
            .flex_col()
            .gap_2()
            .min_w_0()
            .p_3(),
        palette,
    )
    .child(
        div()
            .flex()
            .items_center()
            .gap_3()
            .child(desk::status_label(&label, tone, palette))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(desk::MONO)
                    .text_size(px(12.5))
                    .text_color(rgb(palette.ink))
                    .child(heading),
            )
            .children(card.route.clone().map(|route| {
                div()
                    .flex_none()
                    .font_family(desk::MONO)
                    .text_size(px(11.))
                    .text_color(rgb(palette.tertiary_ink))
                    .child(route)
            })),
    )
    .children(card.lines.iter().map(|(source, words)| {
        div()
            .flex()
            .items_baseline()
            .gap_3()
            .min_w_0()
            .child(mono_caps(source.clone(), palette.tertiary_ink).flex_none())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(13.))
                    .text_color(rgb(palette.ink))
                    .child(words.clone()),
            )
    }))
    .children(card.error.clone().map(|error| {
        div()
            .text_size(px(11.5))
            .text_color(rgb(palette.danger_ink))
            .child(format!("↳ {error}"))
    }))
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
    inspect: Option<Stateful<Div>>,
    open_tools: Rc<RefCell<HashSet<String>>>,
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
        let state = window.use_keyed_state(format!("{}-open", self.id), cx, |_, _| {
            (self.open_tools.borrow().contains(self.id.as_ref()), 0u32)
        });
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
        let part = self.id.to_string();
        let flip = move |cx: &mut gpui::App, state: &gpui::Entity<(bool, u32)>| {
            state.update(cx, |(open, generation), cx| {
                *open = !*open;
                if *open {
                    self.open_tools.borrow_mut().insert(part.clone());
                } else {
                    self.open_tools.borrow_mut().remove(&part);
                }
                *generation = generation.wrapping_add(1);
                cx.notify();
            });
        };
        let click = flip.clone();
        let focus = window
            .use_keyed_state(format!("{}-focus", self.id), cx, |_, cx| {
                cx.focus_handle().tab_stop(expandable)
            })
            .read(cx)
            .clone();
        let disclosure = div()
            .scene_probe(&format!("{}-chip", self.id))
            .id(format!("{}-chip", self.id))
            .debug_selector({
                let id = format!("{}-chip", self.id);
                move || id
            })
            .role(Role::Button)
            .tooltip(crate::gpui_host::icons::hint(&label, palette))
            .aria_label(label)
            .when(expandable, |chip| chip.aria_expanded(open))
            .track_focus(&focus)
            .flex()
            .flex_1()
            .flex_basis(px(96.))
            .flex_wrap()
            .items_center()
            .content_center()
            .gap_x_3()
            .gap_y_1()
            .min_h(px(36.))
            .py_1()
            .px_3()
            .min_w_0()
            .rounded(px(6.))
            .when(expandable, |chip| {
                chip.cursor_pointer()
                    .hover(move |style| crate::gpui_host::shell::raise(style, palette))
            })
            .focus_visible(move |style| style.bg(rgb(palette.recess)).shadow(shell::glow(palette)))
            .child(
                mono_caps(self.tool.family.clone(), palette.tertiary_ink)
                    .flex_none()
                    .max_w_full()
                    .truncate(),
            )
            .child(
                div()
                    .flex_1()
                    .flex_basis(px(64.))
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
            .child(status_label(&self.tool, palette).scene_probe(&format!("{}-status", self.id)))
            .on_key_down(move |event, _, cx| {
                if expandable && matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    flip(cx, &keyboard);
                    cx.stop_propagation();
                }
            })
            .on_click(move |event, window, cx| {
                if expandable && !event.is_keyboard() {
                    window.focus(&focus, cx);
                    click(cx, &toggle);
                    cx.stop_propagation();
                }
            });
        let header = div()
            .scene_probe("focus-tool-chip")
            .flex()
            .flex_wrap()
            .justify_end()
            .items_center()
            .min_h(px(36.))
            .min_w_0()
            .rounded(px(8.))
            .bg(rgb(palette.recess))
            .when(failed, |chip| {
                chip.border_l_2().border_color(rgb(palette.danger_graphic))
            })
            .child(disclosure)
            .children(self.inspect);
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
            .then_some(self.tool.item.error.as_ref())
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
                .scene_probe(&format!("{id}-output"))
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

#[allow(clippy::too_many_arguments)]
pub fn focus_sheet(
    state: &ui::State,
    units: &[Unit],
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
    if units.is_empty() && state.chat.pending_prompts(&[]).next().is_none() {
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
        state.connection.revision(),
        state.chat.selected_session.as_deref(),
        state
            .chat
            .session
            .as_ref()
            .and_then(|session| session.directory.as_deref()),
        state.chat.artifact.is_some(),
        Some(submit.clone()),
        palette.selection,
    );
    let bottom_inset = interaction.take_bottom_inset();
    interaction.observe(state);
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
    let floor = transcript_notice::window_floor(values, has_older_history);
    let listed = transcript_notice::window(state, history.map_or(0, |history| history.list));
    let slots = transcript_notice::slots(
        scope
            .or(state.chat.selected_session.as_deref())
            .unwrap_or_default(),
        listed,
        values,
        records,
        floor,
    );
    let mut list = entries(values, &slots, presentation, &gates);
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
            rating: None,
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
    let mut workspace = None;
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
    let jump_row = jump.and_then(|id| {
        list.iter().position(|entry| match entry {
            Entry::Prompt(message)
            | Entry::Thought { message, .. }
            | Entry::Video { message, .. }
            | Entry::Failure { message, .. }
            | Entry::Captured(message)
            | Entry::Reply { message, .. } => message.id == id,
            Entry::Tool { message, tool, .. } => {
                message.id == id || crate::atelier::attempt_key(&message.id, &tool.item.id) == id
            }
            _ => false,
        })
    });
    let last_replies = list
        .iter()
        .enumerate()
        .filter_map(|(position, entry)| match entry {
            Entry::Reply { message, .. } | Entry::Failure { message, .. } => {
                Some((message.id.as_str(), position))
            }
            _ => None,
        })
        .collect::<std::collections::HashMap<_, _>>()
        .into_values()
        .collect::<HashSet<_>>();
    let above_gap = state
        .chat
        .transcript_pages
        .as_ref()
        .filter(|history| history.page.gap.is_some())
        .map(|history| history.page.above_gap());
    let gap_at = above_gap.and_then(|above| {
        list.iter()
            .position(|entry| entry_message(entry).is_some_and(|id| !above.contains(id)))
    });
    let last_entries = list
        .iter()
        .enumerate()
        .filter_map(|(position, entry)| Some((entry_message(entry)?, position)))
        .collect::<std::collections::HashMap<_, _>>();
    for (position, entry) in list.iter().enumerate() {
        if gap_at == Some(position)
            && let Some(gap) = history_gap(state, &submit)
        {
            rows.push(row(0.).child(gap));
        }
        let pushed = rows.len();
        match entry {
            Entry::Prompt(message) => {
                let scoper = Scoper::new(interaction, message.id.clone());
                let meta = prompts
                    .get(message.id.as_str())
                    .map(|unit| meta(unit))
                    .unwrap_or_default();
                let quote = div()
                    .id(format!("bubble-{}", message.id))
                    .role(Role::Group)
                    .aria_label("You")
                    .scene_probe("focus-prompt-text")
                    .scene_probe(&format!("focus-prompt-{}", message.id))
                    .debug_selector({
                        let id = format!("focus-prompt-{}", message.id);
                        move || id
                    })
                    .flex()
                    .flex_col()
                    .gap_2()
                    .min_w_0()
                    .when(
                        presentation.text_size == crate::presentation::TextSize::Default,
                        |quote| quote.text_size(px(14.)).line_height(px(22.)),
                    )
                    .text_color(rgb(palette.ink))
                    .children(prompt_images(
                        state,
                        message,
                        actionable,
                        interaction,
                        palette,
                    ));
                let parts = prompt_texts(message);
                let scroll = interaction.scroll();
                if position + 1 == list.len()
                    && jump_row.is_none()
                    && parts.iter().any(|part| !part.context.is_empty())
                    && scroll.max_offset().y > px(0.)
                    && scroll.offset().y == -scroll.max_offset().y
                {
                    scroll.scroll_to_bottom();
                }
                let quote = prompt_content(
                    quote,
                    parts,
                    &format!("transcript-{revision}-{}", message.id),
                    &scoper,
                    palette,
                );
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
                    .rounded(px(crate::presentation::tokens::RADIUS_BUBBLE))
                    .bg(rgb(palette.sheet))
                    .border_1()
                    .border_color(rgb(palette.divider))
                    .px(px(18.))
                    .py(px(13.))
                    .child(div().flex_1().min_w_0().child(quote.w_full()).when(
                        !attachments.is_empty(),
                        |column| {
                            column.child(div().flex().flex_wrap().gap_2().children(attachments))
                        },
                    ));
                rows.push(
                    row(10.).flex().justify_end().child(
                        div().flex().min_w_0().max_w(relative(0.78)).child(
                            div()
                                .relative()
                                .flex()
                                .flex_col()
                                .min_w_0()
                                .max_w(px(672.))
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
                                        .child(
                                            receipt_row()
                                                .children(copy_button(
                                                    interaction,
                                                    &message.id,
                                                    message.text.clone(),
                                                    palette,
                                                ))
                                                .children(queued_actions(
                                                    state,
                                                    interaction,
                                                    &submit,
                                                    ("message", &message.id),
                                                    &[super::Queued::Undo, super::Queued::Edit],
                                                    palette,
                                                ))
                                                .child(delivery_status_view(
                                                    &message.id,
                                                    message.delivery,
                                                    palette,
                                                    animate,
                                                )),
                                        ),
                                ),
                        ),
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
            Entry::Video {
                message,
                card,
                lead,
            } => {
                rows.push(
                    row(0.).child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .min_w_0()
                            .w_full()
                            .children(lead.then(|| agent_sigil(&message.author, palette)))
                            .child(super::video::row(
                                state,
                                message,
                                card,
                                interaction,
                                palette,
                                &submit,
                            )),
                    ),
                );
            }
            Entry::Tool {
                message,
                tool,
                lead,
            } if tool.family == "video_gen" => {
                let label = tool.item.output.as_deref().unwrap_or("Preparing video…");
                rows.push(
                    row(0.).child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .min_w_0()
                            .w_full()
                            .children(lead.then(|| agent_sigil(&message.author, palette)))
                            .child(
                                div()
                                    .id(format!("video-progress-{}-{}", message.id, tool.item.id))
                                    .role(Role::Status)
                                    .text_color(rgb(if tool.kind == ToolKind::Error {
                                        palette.danger_ink
                                    } else {
                                        palette.current_ink
                                    }))
                                    .child(label.to_owned()),
                            ),
                    ),
                );
            }
            Entry::Tool {
                message,
                tool,
                lead,
            } if tool.family == "image_gen" => {
                let image = ImageRow {
                    state,
                    interaction,
                    submit: &submit,
                    save: &save_attachment,
                    palette,
                    message,
                    tool,
                };
                rows.push(
                    row(0.).child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .min_w_0()
                            .children(lead.then(|| agent_sigil(&message.author, palette)))
                            .child(image.render()),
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
                let header = lead.then(|| agent_sigil(&message.author, palette));
                let inspect = interaction.inspect.clone().map(|activate| {
                    let key = crate::atelier::attempt_key(&message.id, &tool.item.id);
                    shell::text_action(
                        super::action_button(
                            format!("inspect-{key}"),
                            "Inspect".into(),
                            format!("Inspect {title}", title = tool.label),
                            None,
                            Rc::new(move || activate(key.clone())),
                        ),
                        palette,
                    )
                    .flex_none()
                });
                if let Some(card) = &tool.card {
                    rows.push(
                        row(0.).child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .min_w_0()
                                .children(header)
                                .child(meeting_card(
                                    format!("focus-meeting-{}-{}", message.id, tool.item.id),
                                    card,
                                    palette,
                                )),
                        ),
                    );
                    continue;
                }
                let chip = InkChip {
                    id: format!("focus-tool-{}-{}", message.id, tool.item.id).into(),
                    inspect,
                    open_tools: interaction.open_tools.clone(),
                    tool: (**tool).clone(),
                    title,
                    longest,
                    theme,
                    scoper,
                    animate,
                    palette,
                };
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
                let native = if message.shortened() {
                    None
                } else {
                    interaction.studio.reply(
                        super::composition::Reply {
                            session: &session_key,
                            message: &message.id,
                            index: *index,
                            text,
                            running: message.streaming,
                            stale: actionable.is_none()
                                || state.chat.transcript_refresh_error.is_some(),
                            palette,
                            theme,
                            scoper: scoper.nested(&index.to_string()),
                        },
                        &mut workspace,
                    )
                };
                rows.push(
                    row(0.).child(
                        div()
                            .id(format!("message-{}-{index}", message.id))
                            .debug_selector(move || reply)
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
                                    .scene_probe(&format!("focus-reply-text-{}", message.id))
                                    .text_size(px(presentation.text_size.points()))
                                    .line_height(px(presentation.text_size.points() * 1.45))
                                    .text_color(rgb(palette.ink))
                                    .child(native.unwrap_or_else(|| {
                                        scoped_markdown(
                                            &id,
                                            &message.display_text(text),
                                            theme,
                                            "Assistant table",
                                            Some(&scoper.nested(&index.to_string())),
                                        )
                                        .into_any_element()
                                    })),
                            )
                            .children(caret)
                            .when(last_replies.contains(&position), |column| {
                                column.children(reply_actions(
                                    state,
                                    values,
                                    message,
                                    actionable,
                                    interaction,
                                    palette,
                                    &submit,
                                ))
                            }),
                    ),
                );
            }
            Entry::Failure {
                message,
                reason,
                lead,
            } => {
                rows.push(
                    row(0.).child(
                        div()
                            .min_w_0()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .when(*lead, |column| {
                                column.child(agent_sigil(&message.author, palette))
                            })
                            .child(super::response_failure(&message.id, reason, palette))
                            .children(reply_actions(
                                state,
                                values,
                                message,
                                actionable,
                                interaction,
                                palette,
                                &submit,
                            )),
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
            Entry::Notices(notices) => {
                if let Some(stack) = scope.and_then(|scope| {
                    transcript_notice::Stack::new(
                        scope,
                        notices.clone(),
                        interaction.scroll(),
                        listed,
                    )
                }) {
                    rows.push(row(0.).child(stack));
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
                        .child(mono_caps(
                            format!("Needs you · {kind}"),
                            palette.warning_ink,
                        ))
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
        if let Some(message) = entry_message(entry)
            && last_entries.get(message) == Some(&position)
            && let Some(part) = large_message(state, message, &submit, interaction, palette)
        {
            rows.push(row(0.).child(part));
        }
        if rows.len() > pushed
            && let Some(key) = entry_key(entry)
            && let Some(row) = rows.pop()
        {
            rows.push(row.child(transcript_notice::anchor_probe(
                key,
                entry_message(entry),
                listed,
                interaction.scroll(),
            )));
        }
        if jump_row == Some(position)
            && let Some(row) = rows.pop()
        {
            let scroll = interaction.scroll().clone();
            rows.push(
                row.child(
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
                ),
            );
        }
    }
    if let Some(sheet) = workspace {
        return div()
            .id("artifact-workspace")
            .scene_probe("artifact-workspace")
            .debug_selector(|| "artifact-workspace".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .px(px(super::FOCUS_INSET))
            .child(sheet)
            .into_any_element();
    }
    if interaction.studio.is_open() {
        interaction.dismiss_workspace();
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
        .text_size(px(presentation.text_size.points()))
        .line_height(px(presentation.text_size.points() * 1.45))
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
        .scene_probe("transcript-scroll")
        .child(
            history_scroll(state, interaction, &submit, "Focus").child(
                conversation_inset()
                    .px(px(super::FOCUS_INSET))
                    .child(manuscript)
                    .child(div().flex_none().h(px(bottom_inset + 24.)))
                    .child(tracker(interaction)),
            ),
        )
        .children(
            super::artifact_viewer::artifact_drawer_view(state, submit, palette)
                .filter(|_| interaction.drawer_floats()),
        )
        .children(history_status(state, palette))
        .children(feedback_view(interaction, palette))
        .children(jump_to_live(interaction, palette))
        .into_any_element()
}

const LIVE_EDGE: f32 = 160.;

fn away_from_live(max_offset: f32, offset: f32) -> bool {
    max_offset > LIVE_EDGE && max_offset + offset > LIVE_EDGE
}

fn jump_to_live(interaction: &TranscriptUi, palette: ShellPalette) -> Option<AnyElement> {
    let scroll = interaction.scroll().clone();
    away_from_live(
        f32::from(scroll.max_offset().y),
        f32::from(scroll.offset().y),
    )
    .then(|| {
        div()
            .absolute()
            .bottom(px(crate::presentation::tokens::GROUP))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                super::action_button_with_context(
                    "focus-jump-to-live".into(),
                    "Jump to live".to_owned(),
                    "Jump to the live answer".into(),
                    None,
                    Rc::new(move |cx| {
                        scroll.set_offset(point(scroll.offset().x, -scroll.max_offset().y));
                        scroll.scroll_to_bottom();
                        cx.refresh_windows();
                    }),
                )
                .bg(rgb(palette.sheet))
                .text_color(rgb(palette.ink))
                .shadow(crate::gpui_host::shell::selected_glow(palette)),
            )
            .into_any_element()
    })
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
            .shadow(shell::gate_glow(palette.warning_graphic, breath))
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
                    div()
                        .text_color(rgb(palette.secondary_ink))
                        .text_size(px(crate::presentation::tokens::LABEL.size))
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

    #[gpui::test]
    fn one_file_attached_twice_keeps_two_save_buttons_apart(cx: &mut gpui::TestAppContext) {
        struct Fixture;

        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                crate::gpui_view::node_log::take();
                let mut state = ui::State::default();
                state.chat.session = Some(ui::SessionRow {
                    id: "ses_a".into(),
                    title: "Session".into(),
                    directory: None,
                    parent_id: None,
                    origin: None,
                    activity: 0,
                    archived: false,
                    removed: false,
                    pinned: false,
                    ordinary: true,
                    status_known: true,
                    running: false,
                    waiting: false,
                });
                let attachment = ui::MessagePart::Attachment {
                    name: "notes.txt".into(),
                    mime: "text/plain".into(),
                    digest: "same".into(),
                    bytes: 4,
                };
                let message = ui::Message {
                    id: "sent".into(),
                    created: 1,
                    streaming: false,
                    author: "You".into(),
                    text: String::new(),
                    from_user: true,
                    delivery: ui::DeliveryStatus::Read,
                    parts: vec![attachment.clone(), attachment],
                    rating: None,
                };
                let save: Rc<dyn Fn(u64, String, String, String)> = Rc::new(|_, _, _, _| {});
                let submit: Rc<dyn Fn(Intent)> = Rc::new(|_| {});
                div().children(attachment_controls(
                    &state,
                    &message,
                    Some(1),
                    &save,
                    &submit,
                    crate::presentation::shell_palette("dark", true),
                ))
            }
        }

        let (_, cx) = cx.add_window_view(|_, _| Fixture);
        cx.run_until_parked();
        let nodes = crate::gpui_view::node_log::take();
        let shared = nodes
            .iter()
            .filter(|node| node.contains("save-sent-same"))
            .count();
        assert_eq!(shared, 2, "{nodes:?}");
        let distinct: std::collections::HashSet<_> = nodes.iter().collect();
        assert_eq!(distinct.len(), nodes.len(), "{nodes:?}");
    }

    #[test]
    fn the_jump_chip_shows_only_when_the_reader_is_detached_from_the_live_edge() {
        assert!(!away_from_live(0., 0.), "nothing to scroll");
        assert!(!away_from_live(120., 0.), "short transcripts stay quiet");
        assert!(!away_from_live(900., -900.), "at the live edge");
        assert!(!away_from_live(900., -800.), "within the live edge");
        assert!(away_from_live(900., -400.), "reading history");
        assert!(away_from_live(900., 0.), "at the top of a long transcript");
    }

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
            rating: None,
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
    fn explicit_send_displays_file_then_failed_check_in_pending_and_consumed_focus() {
        let mut state = crate::ui_state_tests::open_session(4, "ses_evidence");
        state.chat.selected_session = Some("ses_evidence".into());
        let mut message = tool_message("completed", "edit", r#"{"path":"src/selection.ts"}"#);
        message
            .parts
            .extend(tool_message("completed", "shell", r#"{"commandPreview":"bun test"}"#).parts);
        for part in &mut message.parts {
            let ui::MessagePart::Tool {
                name,
                structured,
                content,
                ..
            } = part
            else {
                unreachable!()
            };
            if name == "edit" {
                content.push("src/selection.ts\n+return rows[index]".into());
            } else {
                *structured = Some(r#"{"exit":1}"#.into());
                content.push(
                    "17 passed, 1 failed\nselection.test.ts:24 · expected row B, received row A"
                        .into(),
                );
            }
        }
        let messages = vec![message];
        state.chat.transcript = Read::Ready(ui::AtRevision {
            revision: 4,
            value: messages.clone(),
        });
        let mut draft = crate::view::DraftEditor::default();
        draft.edit("What changed in src/selection.ts?".into());
        for attempt in crate::atelier::Attempt::all(&messages) {
            draft.evidence.push(attempt.pin(&state).unwrap());
        }
        assert_eq!(draft.evidence.len(), 2);
        assert_eq!(draft.text(), "What changed in src/selection.ts?");
        let Some(Intent::Send(sent)) = draft.send(&state, None, || ui::DraftIds {
            session_id: "ses_evidence".into(),
            message_id: "msg_sent".into(),
        }) else {
            panic!("Send must admit the two selected references")
        };
        assert!(draft.send(&state, None, || unreachable!()).is_none());
        assert!(draft.text().is_empty() && draft.evidence.is_empty());
        let wire: serde_json::Value =
            serde_json::from_str(sent.text.lines().last().unwrap()).unwrap();
        assert_eq!(wire[0]["eventID"], "tool:call_edit");
        assert_eq!(wire[1]["eventID"], "tool:call_shell");
        let pending = ui::Message {
            id: sent.ids.message_id,
            text: sent.text.clone(),
            delivery: ui::DeliveryStatus::Sent,
            created: 0,
            from_user: true,
            author: String::new(),
            streaming: false,
            parts: vec![],
            rating: None,
        };
        let consumed = ui::Message {
            delivery: ui::DeliveryStatus::Read,
            parts: vec![ui::MessagePart::Text(sent.text.clone())],
            ..pending.clone()
        };
        let shown = [pending, consumed].map(|message| {
            assert_eq!(crate::view::message_markdown(&message), sent.text);
            let parts = prompt_texts(&message);
            assert_eq!(parts.len(), 1);
            let part = &parts[0];
            assert_eq!(part.source, sent.text);
            assert_eq!(part.context.len(), 2);
            assert_eq!(part.context[0].label, "File changes · completed");
            assert_eq!(
                part.context[0].excerpt,
                "src/selection.ts\n+return rows[index]"
            );
            assert_eq!(part.context[1].label, "Run tests · exit 1 · failed");
            assert_eq!(
                part.context[1].excerpt,
                "17 passed, 1 failed\nselection.test.ts:24 · expected row B, received row A"
            );
            part.question.clone()
        });
        assert_eq!(shown, ["What changed in src/selection.ts?"; 2]);
    }

    #[test]
    fn only_complete_bounded_sent_context_separates_from_question_and_image_markers() {
        let item = ycoding_client::atelier::Evidence {
            session_id: "ses_a".into(),
            message_id: "m".into(),
            event_id: "tool:read".into(),
            label: "Read file".into(),
            excerpt: "[Image 1] @file $value `name`".into(),
            source: "read".into(),
        };
        let refs = &[item];
        let text =
            ycoding_client::atelier::evidence_prompt("ses_a", "[Image 1] Explain", refs, refs)
                .unwrap();
        let mut message = ui::Message {
            id: "sent".into(),
            text: text.clone(),
            delivery: ui::DeliveryStatus::Read,
            created: 1,
            from_user: true,
            author: "You".into(),
            streaming: false,
            parts: vec![
                ui::MessagePart::Text(text.clone()),
                ui::MessagePart::Attachment {
                    name: "Image 1.png".into(),
                    mime: "image/png".into(),
                    digest: "png".into(),
                    bytes: 60,
                },
            ],
            rating: None,
        };
        let shown = prompt_texts(&message);
        assert_eq!(shown[0].question, "Explain");
        assert_eq!(shown[0].context[0].excerpt, refs[0].excerpt);
        assert_eq!(crate::view::message_markdown(&message), text);
        let (prefix, array) = text.rsplit_once('\n').unwrap();
        let reference = &array[1..array.len() - 1];
        for input in [
            array.into(),
            format!("{text}\nAnother note"),
            text[..text.len() - 1].into(),
            format!("{prefix}\n[]"),
            format!("{prefix}\n[{reference},{reference}]"),
            format!(
                "{prefix}\n[{reference},{}]",
                reference
                    .replace("ses_a", "ses_b")
                    .replace("tool:read", "other")
            ),
            text.replace("\"revision\":\"", "\"revision\":\"x"),
            text.replace("\"label\":", "\"extra\":1,\"label\":"),
            text.replace("Read file", &"界".repeat(86)),
            text.replace("\\u0040file", &"x".repeat(2049)),
            text.replace("Read file", "hide\\u202etext"),
            text.replace("Read file", "\\u0000"),
            format!(
                "{prefix}\n[{}]",
                (0..9)
                    .map(|n| reference.replace("tool:read", &n.to_string()))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            text.replace("Read file", "line\\nbreak"),
        ] {
            message.parts = vec![ui::MessagePart::Text(input.clone())];
            let display = prompt_texts(&message);
            assert_eq!(display[0].question, input);
            assert!(display[0].context.is_empty());
        }
    }

    #[test]
    fn prompt_texts_hide_only_attached_image_markers_for_display() {
        let ordinary = |message: &ui::Message| {
            prompt_texts(message)
                .into_iter()
                .map(|part| {
                    assert!(part.context.is_empty());
                    (part.index, part.question)
                })
                .collect::<Vec<_>>()
        };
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
            rating: None,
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
            ordinary(&message),
            vec![(0, "compare with [Image 1] and [Image 8]".into())]
        );
        assert_eq!(message.text, text);
        message.parts.truncate(1);
        assert_eq!(ordinary(&message), vec![(0, text.into())]);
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
        assert_eq!(ordinary(&message), vec![(0, "Compare [Image 3]".into())]);
        message.parts[0] = ui::MessagePart::Text("[Image 1] [Image 1]".into());
        assert_eq!(ordinary(&message), vec![(0, "[Image 1] [Image 1]".into())]);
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
