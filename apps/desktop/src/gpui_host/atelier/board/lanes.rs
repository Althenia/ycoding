use std::{collections::HashSet, rc::Rc};

use gpui::{
    AnyElement, App, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, Role,
    Stateful, StatefulInteractiveElement, Styled, Toggled, div, prelude::FluentBuilder, px,
    relative, rgb,
};
use ycoding_client::atelier::{Segment, compile};

use super::{Scope, Zoom};
use crate::{
    atelier::{self, Canvas, DiffFile, DiffKind, DiffLine, Gate, Lane, Sheet, Status, Unit},
    captured_origin::CapturedOrigins,
    fonts,
    gpui_host::{Action as HostAction, Desktop, companion, shell},
    gpui_view::{
        SceneProbe as _,
        intelligent::{self, BlockView, Store},
    },
    presentation::{ShellPalette, tokens},
    ui::{Intent, Page, State, TeamChild},
    view,
};

pub(super) const COMPACT_BREAKPOINT: f32 = 740.;
pub(super) const LANE_GAP: f32 = 18.;
pub(super) const STACK_GAP: f32 = 14.;
pub(super) const CARD_PAD_WIDE: f32 = 18.;
pub(super) const CARD_PAD_COMPACT: f32 = 14.;
pub(super) const CARD_RADIUS: f32 = tokens::RADIUS_COMPOSER;
pub(super) const LANE_MIN_CONVERSATION: f32 = 190.;
pub(super) const LANE_MIN_SAVED: f32 = 185.;
pub(super) const LANE_WEIGHTS: [f32; 3] = [1.0, 2.2, 0.9];
pub(super) const SAVED_EMPTY_COPY: &str = "No saved scenarios or diffs yet.";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum LaneKind {
    Conversation,
    Result,
    Saved,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct LaneLayout {
    pub stacked: bool,
    pub order: [LaneKind; 3],
    pub widths: [f32; 3],
    pub gap: f32,
    pub card_padding: f32,
}

impl Zoom {
    pub(super) fn prompt_lines(self) -> usize {
        match self {
            Self::Overview => 2,
            Self::Reading => 4,
            Self::Detail => 8,
        }
    }

    pub(super) fn diff_file_limit(self) -> usize {
        match self {
            Self::Overview => 3,
            Self::Reading => 3,
            Self::Detail => 6,
        }
    }

    pub(super) fn patch_limit(self) -> usize {
        match self {
            Self::Overview => 0,
            Self::Reading => 8,
            Self::Detail => 16,
        }
    }

    pub(super) fn saved_file_limit(self) -> usize {
        match self {
            Self::Overview => 4,
            Self::Reading => 6,
            Self::Detail => 12,
        }
    }
}

pub(super) fn lane_layout(available_width: f32) -> LaneLayout {
    let available = available_width.max(0.);
    if available <= COMPACT_BREAKPOINT {
        return LaneLayout {
            stacked: true,
            order: [LaneKind::Result, LaneKind::Conversation, LaneKind::Saved],
            widths: [available, available, available],
            gap: STACK_GAP,
            card_padding: CARD_PAD_COMPACT,
        };
    }
    let usable = (available - 2. * LANE_GAP).max(0.);
    let total_weight = LANE_WEIGHTS[0] + LANE_WEIGHTS[1] + LANE_WEIGHTS[2];
    let mut conv = usable * (LANE_WEIGHTS[0] / total_weight);
    let mut saved = usable * (LANE_WEIGHTS[2] / total_weight);
    let mut result = usable - conv - saved;
    if usable >= LANE_MIN_CONVERSATION + LANE_MIN_SAVED + 120. {
        let min_c = LANE_MIN_CONVERSATION;
        let min_s = LANE_MIN_SAVED;
        if conv < min_c {
            let need = min_c - conv;
            conv = min_c;
            result = (result - need).max(0.);
        }
        if saved < min_s {
            let need = min_s - saved;
            saved = min_s;
            result = (result - need).max(0.);
        }
    }
    LaneLayout {
        stacked: false,
        order: [LaneKind::Conversation, LaneKind::Result, LaneKind::Saved],
        widths: [conv, result, saved],
        gap: LANE_GAP,
        card_padding: CARD_PAD_WIDE,
    }
}

pub(super) fn selected_prompt<'a>(
    units: &'a [Unit],
    group: Option<&str>,
    scope: Option<Scope>,
) -> Option<&'a Unit> {
    let chosen = group.and_then(|id| units.iter().find(|unit| unit.id == id));
    let interactive = |unit: &&Unit| !unit.blocks.is_empty();
    match scope {
        Some(Scope::Project) => None,
        Some(Scope::Prompt) => chosen
            .or_else(|| units.iter().rev().find(interactive))
            .or_else(|| units.last()),
        None => chosen.or_else(|| units.last().filter(interactive)),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct SavedScenarioItem {
    pub unit_id: String,
    pub key: String,
    pub block_title: String,
    pub number: usize,
    pub revision: u32,
    pub label: String,
    pub summary: String,
    pub is_pinned: bool,
    pub is_viewing: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct SavedFileItem {
    pub unit_id: Option<String>,
    pub path: String,
    pub additions: u64,
    pub deletions: u64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct UnitDiff {
    pub files: Vec<DiffFile>,
    pub preview_path: Option<String>,
    pub excerpt: Vec<DiffLine>,
}

pub(super) fn collect_unit_diff(unit: &Unit, origins: Option<&CapturedOrigins>) -> UnitDiff {
    let Some(origins) = origins else {
        return UnitDiff::default();
    };
    let mut files = Vec::new();
    let mut preview_path = None;
    let mut excerpt = Vec::new();
    for group in origins
        .groups
        .iter()
        .filter(|group| unit.message_ids.contains(&group.message))
    {
        if group.files.is_empty() {
            files.push(DiffFile {
                message: group.message.clone(),
                path: group.path.clone(),
                additions: group.additions,
                deletions: group.deletions,
            });
            continue;
        }
        for file in &group.files {
            let (additions, deletions) = file.patch.as_deref().map_or((0, 0), atelier::count_patch);
            files.push(DiffFile {
                message: group.message.clone(),
                path: file.path.clone(),
                additions,
                deletions,
            });
            if preview_path.is_none()
                && let Some(patch) = file.patch.as_deref()
            {
                let lines = atelier::excerpt(patch);
                if !lines.is_empty() {
                    preview_path = Some(file.path.clone());
                    excerpt = lines;
                }
            }
        }
    }
    UnitDiff {
        files,
        preview_path,
        excerpt,
    }
}

pub(super) fn collect_saved_files(
    units: &[Unit],
    origins: Option<&CapturedOrigins>,
) -> Vec<SavedFileItem> {
    let Some(origins) = origins else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for group in &origins.groups {
        let unit_id = units
            .iter()
            .find(|unit| unit.message_ids.contains(&group.message))
            .map(|unit| unit.id.clone());
        if group.files.is_empty() {
            if seen.insert(group.path.clone()) {
                items.push(SavedFileItem {
                    unit_id: unit_id.clone(),
                    path: group.path.clone(),
                    additions: group.additions,
                    deletions: group.deletions,
                });
            }
            continue;
        }
        for file in &group.files {
            if !seen.insert(file.path.clone()) {
                continue;
            }
            let (additions, deletions) = file.patch.as_deref().map_or((0, 0), atelier::count_patch);
            items.push(SavedFileItem {
                unit_id: unit_id.clone(),
                path: file.path.clone(),
                additions,
                deletions,
            });
        }
    }
    items
}

pub(super) fn collect_saved_scenarios(units: &[Unit], store: &Store) -> Vec<SavedScenarioItem> {
    let mut items = Vec::new();
    for unit in units {
        let mut answers = unit.blocks.iter().collect::<Vec<_>>();
        answers.sort_by_key(|answer| answer.part);
        for answer in answers {
            let key = store.peek_key(&answer.message, answer.part, &answer.block);
            let viewing = store.viewing(&key);
            let pinned = store.pinned(&key);
            for row in store.saved(&key) {
                items.push(SavedScenarioItem {
                    unit_id: unit.id.clone(),
                    key: key.clone(),
                    block_title: answer.title.clone(),
                    number: row.number,
                    revision: row.revision,
                    label: row.label,
                    summary: row.summary,
                    is_pinned: pinned.contains(&row.number),
                    is_viewing: viewing == Some(row.number),
                });
            }
        }
    }
    items
}

pub(super) fn collect_subagents<'a>(
    board: &'a atelier::Board,
    unit_id: &str,
) -> Vec<&'a TeamChild> {
    let Some(group) = find_group(board, unit_id) else {
        return Vec::new();
    };
    group
        .lanes
        .iter()
        .filter(|(lane, _)| *lane == Lane::Agents)
        .flat_map(|(_, entries)| entries)
        .filter_map(|entry| match &entry.sheet {
            Sheet::Subagent(child) => Some(child.as_ref()),
            _ => None,
        })
        .collect()
}

pub(super) fn collect_gates<'a>(board: &'a atelier::Board, unit_id: &str) -> Vec<&'a Gate> {
    let Some(group) = find_group(board, unit_id) else {
        return Vec::new();
    };
    group
        .lanes
        .iter()
        .filter(|(lane, _)| *lane == Lane::Gate)
        .flat_map(|(_, entries)| entries)
        .filter_map(|entry| match &entry.sheet {
            Sheet::Gate(gate) => Some(gate),
            _ => None,
        })
        .collect()
}

fn find_group<'a>(board: &'a atelier::Board, unit_id: &str) -> Option<&'a Canvas> {
    board
        .groups
        .iter()
        .find(|group| group.unit.as_ref().is_some_and(|unit| unit.id == unit_id))
}

fn status_visual(status: Status, palette: ShellPalette) -> (&'static str, u32, u32) {
    match status {
        Status::Running => ("Running", palette.current_ink, palette.accent_graphic),
        Status::Done => ("Done", palette.success_ink, palette.success_graphic),
        Status::Failed => ("Failed", palette.danger_ink, palette.danger_graphic),
        Status::Interrupted => ("Interrupted", palette.warning_ink, palette.warning_graphic),
    }
}

fn card_surface(palette: ShellPalette, padding: f32) -> Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .p(px(padding))
        .gap(px(12.))
        .rounded(px(CARD_RADIUS))
        .border_1()
        .border_color(rgb(palette.divider))
        .bg(if palette.daylight() {
            rgb(palette.sheet).into()
        } else {
            shell::alpha(0x15161e, 0.97)
        })
        .shadow(shell::paper_shadow(palette))
}

fn lane_heading(title: &'static str, palette: ShellPalette) -> Div {
    div()
        .text_size(px(tokens::SECTION_HEADING.size))
        .line_height(px(tokens::SECTION_HEADING.line))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(palette.ink))
        .child(title)
}

fn status_pill(status: Status, palette: ShellPalette) -> Div {
    let (label, ink, dot) = status_visual(status, palette);
    shell::state_mark(label, ink, dot)
}

fn store_action_button(
    id: String,
    text: &'static str,
    label: String,
    pressed: Option<bool>,
    palette: ShellPalette,
    action: Rc<dyn Fn(&mut App)>,
) -> Stateful<Div> {
    let keyboard = action.clone();
    shell::text_action(
        div()
            .id(id.clone())
            .scene_probe(&id)
            .debug_selector(move || id.clone())
            .role(Role::Button)
            .aria_label(label)
            .when_some(pressed, |element, is_pressed| {
                element.aria_toggled(if is_pressed {
                    Toggled::True
                } else {
                    Toggled::False
                })
            })
            .focusable()
            .tab_stop(true)
            .px(px(tokens::RELATED))
            .py_1()
            .rounded(px(tokens::RADIUS_CONTROL))
            .cursor_pointer()
            .when(pressed == Some(true), |button| {
                button
                    .font_weight(FontWeight::SEMIBOLD)
                    .bg(rgb(palette.current))
                    .text_color(rgb(palette.current_ink))
            })
            .active(move |style| style.bg(rgb(palette.selected)))
            .focus_visible(move |style| style.shadow(shell::glow(palette)))
            .child(text)
            .on_key_down(move |event, _, cx| {
                if event.keystroke.key == "enter" || event.keystroke.key == "space" {
                    keyboard(cx);
                    cx.stop_propagation();
                }
            })
            .on_click(move |event, _, cx| {
                if !event.is_keyboard() {
                    action(cx);
                }
                cx.stop_propagation();
            }),
        palette,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render(
    desktop: &Desktop,
    state: &State,
    units: &[Unit],
    board: &atelier::Board,
    unit: &Unit,
    palette: ShellPalette,
    chips: Option<AnyElement>,
    available_width: f32,
    zoom: Zoom,
) -> AnyElement {
    let store = intelligent::store(&desktop.transcript_ui);
    let origins = crate::captured_origin::current(state);
    let layout = lane_layout(available_width);
    let session_title = state
        .chat
        .session
        .as_ref()
        .map(|session| view::safe_text(&session.title))
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| "Workspace".to_owned());

    let bar = div()
        .id("board-bar")
        .scene_probe("board-bar")
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_3()
        .w_full()
        .min_w_0()
        .pt(px(if layout.stacked { 8. } else { 12. }))
        .pb(px(4.))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(20.))
                .line_height(px(26.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(palette.ink))
                .child(session_title),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    shell::text_action(
                        desktop
                            .button(
                                format!("board-open-focus-{}", unit.id),
                                "Open in Focus",
                                None,
                                HostAction::AtelierSheet(
                                    unit.id.clone(),
                                    format!("prompt:{}", unit.id),
                                ),
                            )
                            .aria_label("Open selected prompt in Focus"),
                        palette,
                    )
                    .border_1()
                    .border_color(rgb(palette.divider))
                    .bg(rgb(palette.sheet)),
                )
                .child(
                    shell::text_action(
                        desktop
                            .button(
                                "board-sessions",
                                "Sessions",
                                None,
                                HostAction::Intent(Intent::Show(Page::Sessions)),
                            )
                            .aria_label("Open Sessions"),
                        palette,
                    )
                    .border_1()
                    .border_color(rgb(palette.divider))
                    .bg(rgb(palette.sheet)),
                ),
        );

    let conversation = render_conversation_lane(desktop, units, unit, palette, &layout, zoom);
    let saved = render_saved_lane(desktop, units, origins, &store, palette, &layout, zoom);
    let result = render_result_lane(
        desktop, board, unit, origins, &store, palette, &layout, zoom,
    );

    let mut lanes_row = if layout.stacked {
        div()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .gap(px(layout.gap))
    } else {
        div()
            .flex()
            .flex_row()
            .items_stretch()
            .w_full()
            .min_w_0()
            .gap(px(layout.gap))
    };
    let mut conv_slot = Some(conversation);
    let mut res_slot = Some(result);
    let mut saved_slot = Some(saved);
    for kind in layout.order {
        let lane = match kind {
            LaneKind::Conversation => conv_slot.take(),
            LaneKind::Result => res_slot.take(),
            LaneKind::Saved => saved_slot.take(),
        };
        lanes_row = lanes_row.children(lane);
    }

    div()
        .id("board-prompt-lanes")
        .scene_probe("board-prompt-lanes")
        .debug_selector(|| "board-prompt-lanes".to_owned())
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(bar)
        .children(chips)
        .child(lanes_row)
        .into_any_element()
}

fn lane_container(
    probe: &'static str,
    weight: f32,
    min_width: f32,
    stacked: bool,
    padding: f32,
    palette: ShellPalette,
) -> Stateful<Div> {
    let mut card = card_surface(palette, padding)
        .scene_probe(probe)
        .id(probe)
        .debug_selector(move || probe.to_owned())
        .when(stacked, |card| card.w_full())
        .when(!stacked && min_width > 0., |card| card.min_w(px(min_width)));
    if !stacked {
        let style = card.style();
        style.flex_grow = Some(weight);
        style.flex_shrink = Some(1.);
        style.flex_basis = Some(relative(0.).into());
    }
    card
}

fn render_conversation_lane(
    desktop: &Desktop,
    units: &[Unit],
    selected: &Unit,
    palette: ShellPalette,
    layout: &LaneLayout,
    zoom: Zoom,
) -> Stateful<Div> {
    let mut lane = lane_container(
        "board-lane-conversation",
        LANE_WEIGHTS[0],
        LANE_MIN_CONVERSATION,
        layout.stacked,
        layout.card_padding,
        palette,
    )
    .child(lane_heading("Conversation", palette));

    let prompt_list = div()
        .flex()
        .flex_col()
        .min_w_0()
        .gap(px(8.))
        .id("board-lanes-prompts")
        .role(Role::List)
        .aria_label("Conversation prompts")
        .children(units.iter().rev().map(|item| {
            let is_selected = item.id == selected.id;
            let text = item
                .prompt
                .as_deref()
                .map(view::safe_text)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "Continued work".to_owned());
            let label = crate::timeline::first_line(&text, 48);
            let attachment_count = item.attachments.len();
            let body = div()
                .flex()
                .flex_col()
                .min_w_0()
                .w_full()
                .gap(px(6.))
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(13.))
                        .line_height(px(19.))
                        .line_clamp(zoom.prompt_lines())
                        .text_ellipsis()
                        .text_color(rgb(palette.ink))
                        .child(text),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(status_pill(item.status, palette))
                        .when(attachment_count > 0, |meta| {
                            meta.child(
                                div()
                                    .font_family(fonts::MONO_FAMILY)
                                    .text_size(px(11.))
                                    .text_color(rgb(palette.secondary_ink))
                                    .child(if attachment_count == 1 {
                                        "1 attachment".to_owned()
                                    } else {
                                        format!("{attachment_count} attachments")
                                    }),
                            )
                        }),
                );
            let tx = desktop.sender.clone();
            let unit_id = item.id.clone();
            crate::gpui_view::action_button_with_body(
                format!("board-conv-{}", item.id),
                body,
                format!("Select prompt: {label}"),
                Some(is_selected),
                Rc::new(move || {
                    let _ = tx.try_send(HostAction::Board(super::Action::Group(unit_id.clone())));
                }),
            )
            .w_full()
            .min_w_0()
            .p(px(12.))
            .rounded(px(tokens::RADIUS_BUBBLE))
            .border_1()
            .border_color(rgb(if is_selected {
                palette.accent_graphic
            } else {
                palette.divider
            }))
            .bg(rgb(if is_selected {
                palette.current
            } else {
                palette.recess
            }))
            .hover(move |style| shell::raise(style, palette))
        }));

    lane = lane.child(prompt_list);

    let compiled = compile(&selected.source);
    let prose = compiled
        .segments
        .iter()
        .filter_map(|segment| match segment {
            Segment::Text(text) if !text.trim().is_empty() => Some(text.trim().to_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    if !prose.is_empty() {
        lane = lane.child(
            div()
                .min_w_0()
                .pt(px(8.))
                .border_t_1()
                .border_color(rgb(palette.divider))
                .text_size(px(13.))
                .line_height(px(20.))
                .line_clamp(zoom.prompt_lines().max(4))
                .text_ellipsis()
                .text_color(rgb(palette.secondary_ink))
                .child(view::safe_text(&prose)),
        );
    }

    lane
}

#[allow(clippy::too_many_arguments)]
fn render_result_lane(
    desktop: &Desktop,
    board: &atelier::Board,
    unit: &Unit,
    origins: Option<&CapturedOrigins>,
    store: &Store,
    palette: ShellPalette,
    layout: &LaneLayout,
    zoom: Zoom,
) -> Stateful<Div> {
    let subagents = collect_subagents(board, &unit.id);
    let gates = collect_gates(board, &unit.id);
    let diff = collect_unit_diff(unit, origins);
    let revision = desktop.state.connection.revision();

    let mut lane = lane_container(
        "board-lane-result",
        LANE_WEIGHTS[1],
        0.,
        layout.stacked,
        layout.card_padding,
        palette,
    )
    .child(lane_heading("Working result", palette))
    .child(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(status_pill(unit.status, palette))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .font_family(fonts::MONO_FAMILY)
                    .text_size(px(11.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(if unit.steps == 1 {
                        "1 step".to_owned()
                    } else {
                        format!("{} steps", unit.steps)
                    })
                    .child(if unit.tools == 1 {
                        "1 tool".to_owned()
                    } else {
                        format!("{} tools", unit.tools)
                    })
                    .when(!subagents.is_empty(), |meta| {
                        meta.child(if subagents.len() == 1 {
                            "1 subagent".to_owned()
                        } else {
                            format!("{} subagents", subagents.len())
                        })
                    }),
            ),
    );

    if !gates.is_empty()
        && let Some(rev) = revision
    {
        for gate in gates {
            let key = crate::view::RequestKey {
                revision: rev,
                owner_session_id: gate.owner.clone(),
                id: gate.key.clone(),
            };
            let title = view::safe_text(&gate.title);
            lane = lane.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .p(px(10.))
                    .rounded(px(tokens::RADIUS_CARD))
                    .border_1()
                    .border_color(rgb(palette.warning_graphic))
                    .bg(rgb(palette.warning_tonal))
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(shell::state_mark(
                                gate.kind,
                                palette.warning_ink,
                                palette.warning_graphic,
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.))
                                    .text_color(rgb(palette.ink))
                                    .child(title),
                            ),
                    )
                    .child(shell::text_action(
                        desktop.button(
                            format!("board-gate-{}", gate.key),
                            "Review",
                            None,
                            HostAction::AtelierGate(key),
                        ),
                        palette,
                    )),
            );
        }
    }

    let compiled = compile(&unit.source);
    let mut ordered = unit.blocks.iter().collect::<Vec<_>>();
    ordered.sort_by_key(|answer| answer.part);
    for answer in &ordered {
        let Some(block) = compiled.block(&answer.block).cloned() else {
            continue;
        };
        let key = store.key_for(&answer.message, answer.part, &answer.block);
        lane = lane.child(BlockView {
            store: store.clone(),
            key: key.clone(),
            block,
            palette,
            stale: false,
        });
        if let Some((left, right, lines)) = store.pinned_comparison(&key) {
            let cell = |text: String, strong: bool| {
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.))
                    .text_color(rgb(if strong {
                        palette.ink
                    } else {
                        palette.secondary_ink
                    }))
                    .child(view::safe_text(&text))
            };
            let summary = lines
                .iter()
                .map(|line| {
                    format!(
                        "{} {} → {} · {}",
                        line.label,
                        line.left,
                        line.right,
                        line.ratio
                            .map_or_else(|| "—".into(), intelligent::ratio_text)
                    )
                })
                .collect::<Vec<_>>()
                .join(" | ");
            let id = format!("variant-comparison-{key}");
            lane = lane.child(
                div()
                    .scene_probe(&format!("{id}={summary}"))
                    .id(id.clone())
                    .debug_selector(move || id.clone())
                    .role(Role::Table)
                    .aria_label(format!("Comparison of saved scenarios {left} and {right}"))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .rounded(px(10.))
                    .bg(rgb(palette.recess))
                    .border_1()
                    .border_color(rgb(palette.divider))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(cell("Reading".into(), true))
                            .child(cell(format!("Saved {left}"), true))
                            .child(cell(format!("Saved {right}"), true))
                            .child(cell("Change".into(), true)),
                    )
                    .children(lines.into_iter().map(|line| {
                        div()
                            .flex()
                            .gap_2()
                            .child(cell(line.label, false))
                            .child(cell(line.left, true))
                            .child(cell(line.right, true))
                            .child(cell(
                                line.ratio
                                    .map_or_else(|| "—".into(), intelligent::ratio_text),
                                false,
                            ))
                    })),
            );
        }
    }

    let show_prose = if let Some(notice) = unit.preview_notice() {
        lane = lane.child(div().text_color(rgb(palette.secondary_ink)).child(notice));
        unit.answer.is_some()
    } else {
        ordered.is_empty() && (unit.answer.is_some() || unit.failure().is_none())
    };
    if show_prose {
        let prose = unit
            .answer
            .as_deref()
            .map(view::safe_text)
            .filter(|s| !s.trim().is_empty());
        lane = lane.child(
            div()
                .min_w_0()
                .text_size(px(14.))
                .line_height(px(21.))
                .text_color(rgb(if prose.is_some() {
                    palette.ink
                } else {
                    palette.secondary_ink
                }))
                .child(prose.unwrap_or_else(|| match unit.status {
                    Status::Running => "Working on this request…".to_owned(),
                    Status::Interrupted => "Interrupted before a final answer.".to_owned(),
                    _ => "No answer reported".to_owned(),
                })),
        );
    }

    if let Some(reason) = unit.failure() {
        lane = lane.child(
            div()
                .min_w_0()
                .text_color(rgb(palette.danger_ink))
                .child(reason.to_owned()),
        );
    }

    if zoom != Zoom::Overview {
        let tools = unit
            .recorded
            .iter()
            .flat_map(|step| &step.parts)
            .filter_map(|part| match part {
                atelier::Recorded::Tool {
                    title,
                    status,
                    duration,
                    ..
                } => Some((title, status, duration.as_deref())),
                _ => None,
            })
            .take(5)
            .collect::<Vec<_>>();
        if !tools.is_empty() {
            lane = lane.child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .gap(px(4.))
                    .pt(px(4.))
                    .border_t_1()
                    .border_color(rgb(palette.divider))
                    .children(tools.into_iter().map(|(title, status, duration)| {
                        let ink = match status.as_str() {
                            "failed" | "error" => palette.danger_ink,
                            "running" => palette.current_ink,
                            "completed" => palette.success_ink,
                            _ => palette.secondary_ink,
                        };
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .min_w_0()
                            .font_family(fonts::MONO_FAMILY)
                            .text_size(px(11.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(rgb(palette.secondary_ink))
                                    .child(view::safe_text(title)),
                            )
                            .child(div().flex_none().text_color(rgb(ink)).child(
                                duration.map_or_else(
                                    || view::safe_text(status),
                                    |d| format!("{} · {}", view::safe_text(status), d),
                                ),
                            ))
                    })),
            );
        }
    }

    if !subagents.is_empty() {
        lane = lane.child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .gap(px(6.))
                .id("board-lanes-children")
                .role(Role::List)
                .aria_label("Subagents")
                .children(subagents.into_iter().map(|child| {
                    let title = view::safe_text(&child.title);
                    let agent = child
                        .agent
                        .as_deref()
                        .map(view::safe_text)
                        .unwrap_or_else(|| "Subagent".to_owned());
                    let state_text = view::safe_text(&child.status);
                    let state_ink = match child.status.as_str() {
                        "completed" => palette.success_ink,
                        "failed" | "lost" => palette.danger_ink,
                        "running" | "starting" => palette.current_ink,
                        _ => palette.secondary_ink,
                    };
                    let body = div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .w_full()
                        .min_w_0()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(13.))
                                .text_color(rgb(palette.ink))
                                .child(format!("{agent} · {title}")),
                        )
                        .child(
                            div()
                                .flex_none()
                                .font_family(fonts::MONO_FAMILY)
                                .text_size(px(11.))
                                .text_color(rgb(state_ink))
                                .child(state_text),
                        );
                    let tx = desktop.sender.clone();
                    let unit_id = unit.id.clone();
                    let sheet = format!("subagent:{}", child.session_id);
                    crate::gpui_view::action_button_with_body(
                        format!("board-subagent-{}", child.session_id),
                        body,
                        format!("Open {title} in Focus"),
                        None,
                        Rc::new(move || {
                            let _ = tx
                                .try_send(HostAction::AtelierSheet(unit_id.clone(), sheet.clone()));
                        }),
                    )
                    .w_full()
                    .min_w_0()
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(tokens::RADIUS_CONTROL))
                    .border_1()
                    .border_color(rgb(palette.divider))
                    .bg(rgb(palette.recess))
                    .hover(move |style| shell::raise(style, palette))
                })),
        );
    }

    if !unit.shells.is_empty() {
        lane = lane.child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .gap(px(4.))
                .id("board-lanes-shells")
                .role(Role::List)
                .aria_label("Shell runs")
                .children(
                    unit.shells
                        .iter()
                        .map(|attempt| desktop.board_attempt(attempt, zoom, palette)),
                ),
        );
    }

    if !diff.files.is_empty() {
        let patch_limit = zoom.patch_limit();
        let file_limit = zoom.diff_file_limit();
        let mut diff_card = div()
            .flex()
            .flex_col()
            .min_w_0()
            .gap(px(6.))
            .p(px(12.))
            .rounded(px(tokens::RADIUS_CARD))
            .border_1()
            .border_color(rgb(palette.divider))
            .bg(rgb(palette.recess))
            .id("board-lanes-changes")
            .role(Role::Region)
            .aria_label("Recorded changes")
            .children(diff.files.iter().take(file_limit).map(|file| {
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .min_w_0()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(fonts::MONO_FAMILY)
                            .text_size(px(11.))
                            .text_color(rgb(palette.ink))
                            .child(preview_line(view::safe_text(&file.path))),
                    )
                    .child(diff_delta(file.additions, file.deletions, palette))
            }));
        if patch_limit > 0 && !diff.excerpt.is_empty() {
            diff_card = diff_card.child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .gap(px(2.))
                    .pt(px(6.))
                    .border_t_1()
                    .border_color(rgb(palette.divider))
                    .id("board-lanes-preview")
                    .role(Role::Region)
                    .aria_label(format!(
                        "Diff preview: {}",
                        diff.preview_path.as_deref().unwrap_or("file")
                    ))
                    .children(diff.excerpt.iter().take(patch_limit).map(|line| {
                        let (ink, bg) = match line.kind {
                            DiffKind::Added => (palette.success_ink, palette.success_tonal),
                            DiffKind::Removed => (palette.danger_ink, palette.danger_tonal),
                            DiffKind::Hunk => (palette.current_ink, palette.recess),
                            DiffKind::Context => (palette.secondary_ink, palette.recess),
                        };
                        div()
                            .min_w_0()
                            .px_2()
                            .py(px(1.))
                            .truncate()
                            .font_family(fonts::MONO_FAMILY)
                            .text_size(px(11.))
                            .bg(rgb(bg))
                            .text_color(rgb(ink))
                            .child(preview_line(view::safe_text(&line.text)))
                    })),
            );
        }
        if revision.is_some() {
            diff_card = diff_card.child(shell::text_action(
                desktop.button(
                    "board-open-changes",
                    "Review changes",
                    None,
                    HostAction::Companion(companion::Action::Show(crate::companion::Tab::Changes)),
                ),
                palette,
            ));
        }
        lane = lane.child(diff_card);
    }

    lane
}

fn preview_line(text: String) -> gpui::Stateful<Div> {
    crate::gpui_view::says(gpui::div(), Role::Label, text)
}

fn diff_delta(additions: u64, deletions: u64, palette: ShellPalette) -> Div {
    div()
        .flex()
        .flex_none()
        .gap(px(6.))
        .font_family(fonts::MONO_FAMILY)
        .text_size(px(11.))
        .child(crate::gpui_view::says(
            div().text_color(rgb(palette.success_ink)),
            Role::Label,
            format!("+{additions}"),
        ))
        .child(crate::gpui_view::says(
            div().text_color(rgb(palette.danger_ink)),
            Role::Label,
            format!("−{deletions}"),
        ))
}

#[allow(clippy::too_many_arguments)]
fn render_saved_lane(
    desktop: &Desktop,
    units: &[Unit],
    origins: Option<&CapturedOrigins>,
    store: &Store,
    palette: ShellPalette,
    layout: &LaneLayout,
    zoom: Zoom,
) -> Stateful<Div> {
    let scenarios = collect_saved_scenarios(units, store);
    let files = collect_saved_files(units, origins);
    let typed_unit = units.iter().rev().find(|unit| !unit.blocks.is_empty());

    let mut lane = lane_container(
        "board-lane-variants",
        LANE_WEIGHTS[2],
        LANE_MIN_SAVED,
        layout.stacked,
        layout.card_padding,
        palette,
    )
    .child(lane_heading("Saved", palette));

    if scenarios.is_empty() && files.is_empty() {
        lane = lane.child(
            div()
                .text_size(px(13.))
                .line_height(px(19.))
                .text_color(rgb(palette.secondary_ink))
                .child(SAVED_EMPTY_COPY),
        );
    } else {
        if !scenarios.is_empty() {
            lane = lane
                .child(
                    div()
                        .font_family(fonts::MONO_FAMILY)
                        .text_size(px(11.))
                        .text_color(rgb(palette.secondary_ink))
                        .child("Scenarios"),
                )
                .children(scenarios.into_iter().map(|row| {
                    let bars = store.variant_bars(&row.key);
                    let number = row.number;
                    let key = row.key.clone();
                    let probe_id = format!("variant-{}-{number}={}", row.key, row.summary);
                    let thumb_id = format!("variant-thumbnail-{}-{number}", row.key);
                    let is_pinned = row.is_pinned;
                    let is_viewing = row.is_viewing;
                    let thumbnail = div()
                        .scene_probe(&thumb_id)
                        .id(thumb_id.clone())
                        .debug_selector(move || thumb_id.clone())
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .children(bars.get(&number).into_iter().flatten().map(|fraction| {
                            div()
                                .h(px(4.))
                                .w_full()
                                .rounded(px(2.))
                                .bg(rgb(palette.recess))
                                .child(
                                    div()
                                        .h_full()
                                        .w(relative((*fraction).clamp(0., 1.)))
                                        .rounded(px(2.))
                                        .bg(rgb(palette.accent_graphic)),
                                )
                        }));
                    let make_act =
                        |name: &'static str,
                         text: &'static str,
                         help: String,
                         pressed: Option<bool>,
                         run: fn(&Store, &str, usize)| {
                            let (store, key) = (store.clone(), key.clone());
                            store_action_button(
                                format!("variant-{name}-{key}-{number}"),
                                text,
                                help,
                                pressed,
                                palette,
                                Rc::new(move |cx| {
                                    run(&store, &key, number);
                                    cx.refresh_windows();
                                }),
                            )
                        };
                    div()
                        .scene_probe(&probe_id)
                        .id(probe_id.clone())
                        .debug_selector(move || probe_id.clone())
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .p(px(10.))
                        .rounded(px(tokens::RADIUS_CONTROL))
                        .bg(rgb(if is_viewing {
                            palette.current
                        } else {
                            palette.recess
                        }))
                        .border_1()
                        .border_color(rgb(if is_viewing {
                            palette.accent_graphic
                        } else {
                            palette.divider
                        }))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(palette.ink))
                                .child(view::safe_text(&format!(
                                    "{} · r{}",
                                    row.label, row.revision
                                ))),
                        )
                        .child(thumbnail)
                        .child(
                            div()
                                .font_family(fonts::MONO_FAMILY)
                                .text_size(px(11.))
                                .text_color(rgb(palette.secondary_ink))
                                .child(view::safe_text(&format!(
                                    "{} · {}",
                                    row.block_title, row.summary
                                ))),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_1()
                                .child(make_act(
                                    "pin",
                                    if is_pinned { "Unpin" } else { "Pin" },
                                    if is_pinned {
                                        format!("Unpin saved scenario {number} from the comparison")
                                    } else {
                                        format!("Pin saved scenario {number} to compare")
                                    },
                                    Some(is_pinned),
                                    Store::pin_variant,
                                ))
                                .child(make_act(
                                    "open",
                                    "Open",
                                    format!("Open saved scenario {number} in the working result"),
                                    Some(is_viewing),
                                    |s, k, n| s.view_saved(k, Some(n)),
                                ))
                                .child(make_act(
                                    "restore",
                                    "Restore",
                                    format!("Restore saved scenario {number} as a new revision"),
                                    None,
                                    Store::restore,
                                ))
                                .child(make_act(
                                    "fork",
                                    "Fork",
                                    format!("Fork a new branch from saved scenario {number}"),
                                    None,
                                    Store::fork,
                                )),
                        )
                }));
        }

        if !files.is_empty() {
            lane = lane
                .child(
                    div()
                        .font_family(fonts::MONO_FAMILY)
                        .text_size(px(11.))
                        .text_color(rgb(palette.secondary_ink))
                        .child("Changed files"),
                )
                .children(files.into_iter().take(zoom.saved_file_limit()).map(|file| {
                    let path_text = view::safe_text(&file.path);
                    let content = div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .min_w_0()
                        .w_full()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family(fonts::MONO_FAMILY)
                                .text_size(px(11.))
                                .text_color(rgb(palette.ink))
                                .child(path_text.clone()),
                        )
                        .child(diff_delta(file.additions, file.deletions, palette));
                    if let Some(unit_id) = file.unit_id {
                        let tx = desktop.sender.clone();
                        let sheet = format!("diff:{unit_id}");
                        crate::gpui_view::action_button_with_body(
                            format!("board-saved-file-{}", file.path),
                            content,
                            format!("Open changes for {path_text}"),
                            None,
                            Rc::new(move || {
                                let _ = tx.try_send(HostAction::AtelierSheet(
                                    unit_id.clone(),
                                    sheet.clone(),
                                ));
                            }),
                        )
                        .w_full()
                        .min_w_0()
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(tokens::RADIUS_CONTROL))
                        .border_1()
                        .border_color(rgb(palette.divider))
                        .bg(rgb(palette.recess))
                        .hover(move |style| shell::raise(style, palette))
                        .into_any_element()
                    } else {
                        div()
                            .w_full()
                            .min_w_0()
                            .px(px(10.))
                            .py(px(8.))
                            .rounded(px(tokens::RADIUS_CONTROL))
                            .border_1()
                            .border_color(rgb(palette.divider))
                            .bg(rgb(palette.recess))
                            .child(content)
                            .into_any_element()
                    }
                }));
        }
    }

    if let Some(unit) = typed_unit {
        lane = lane.child(shell::text_action(
            desktop.button(
                "board-open-prompt-view",
                "Open prompt view",
                None,
                HostAction::Board(super::Action::Group(unit.id.clone())),
            ),
            palette,
        ));
    }

    lane
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        captured_origin::{CapturedOrigins, File, Group},
        companion::Owner,
        ui::{self, DeliveryStatus, Message},
    };

    fn make_unit(id: &str, prompt: &str, blocks: Vec<atelier::AnswerBlock>) -> Unit {
        Unit {
            id: id.into(),
            prompt: Some(prompt.into()),
            attachments: vec![],
            status: Status::Done,
            steps: 1,
            tools: 0,
            agent: Some("build".into()),
            answer: Some("Done".into()),
            source: String::new(),
            blocks,
            tool_children: vec![],
            shells: vec![],
            recorded: vec![],
            message_ids: vec![format!("m-{id}")],
            started: 100,
            ended: Some(200),
        }
    }

    fn block(id: &str, title: &str) -> atelier::AnswerBlock {
        atelier::AnswerBlock {
            message: format!("m-{id}"),
            part: 0,
            block: id.into(),
            title: title.into(),
            scenario: "default".into(),
        }
    }

    #[test]
    fn lane_layout_matches_v3_proportions_and_stacks_result_first_at_740() {
        let wide = lane_layout(1299.);
        assert!(!wide.stacked);
        assert_eq!(
            wide.order,
            [LaneKind::Conversation, LaneKind::Result, LaneKind::Saved]
        );
        assert_eq!(wide.gap, 18.);
        assert_eq!(wide.card_padding, 18.);
        assert!(wide.widths[0] >= LANE_MIN_CONVERSATION);
        assert!(wide.widths[2] >= LANE_MIN_SAVED);
        assert!(wide.widths[1] > wide.widths[0] && wide.widths[1] > wide.widths[2]);
        let sum = wide.widths[0] + wide.widths[1] + wide.widths[2] + 2. * wide.gap;
        assert!((sum - 1299.).abs() < 0.01);

        let tablet = lane_layout(902.);
        assert!(!tablet.stacked);
        assert!(tablet.widths[0] >= LANE_MIN_CONVERSATION);
        assert!(tablet.widths[2] >= LANE_MIN_SAVED);
        assert!(tablet.widths[1] > tablet.widths[0] && tablet.widths[1] > tablet.widths[2]);

        let boundary = lane_layout(740.);
        assert!(boundary.stacked);
        assert_eq!(
            boundary.order,
            [LaneKind::Result, LaneKind::Conversation, LaneKind::Saved]
        );
        assert_eq!(boundary.card_padding, 14.);

        let phone = lane_layout(343.);
        assert!(phone.stacked);
        assert_eq!(phone.widths, [343., 343., 343.]);

        let edge = lane_layout(741.);
        assert!(!edge.stacked);
        assert!(edge.widths[1] > 0.);
        let edge_sum = edge.widths[0] + edge.widths[1] + edge.widths[2] + 2. * edge.gap;
        assert!((edge_sum - 741.).abs() < 0.01);
    }

    #[test]
    fn selected_prompt_ignores_stale_ids_and_respects_scope() {
        let plain = make_unit("plain", "Follow-up", vec![]);
        let interactive = make_unit("bike", "Show bike", vec![block("bike", "Bicycle")]);
        let units = vec![interactive, plain];

        assert_eq!(
            selected_prompt(&units, Some("missing-from-other-session"), None),
            None
        );
        assert_eq!(
            selected_prompt(
                &units,
                Some("missing-from-other-session"),
                Some(Scope::Prompt)
            )
            .map(|u| u.id.as_str()),
            Some("bike")
        );
        assert_eq!(
            selected_prompt(&units, Some("plain"), Some(Scope::Prompt)).map(|u| u.id.as_str()),
            Some("plain")
        );
        assert_eq!(
            selected_prompt(&units, Some("bike"), Some(Scope::Project)),
            None
        );
        let only_plain = vec![make_unit("only", "Hello", vec![])];
        assert_eq!(
            selected_prompt(&only_plain, None, Some(Scope::Prompt)).map(|u| u.id.as_str()),
            Some("only")
        );
    }

    #[test]
    fn saved_files_deduplicate_and_preserve_owning_unit_without_fabricating() {
        let u1 = make_unit("u1", "First", vec![]);
        let u2 = make_unit("u2", "Second", vec![]);
        let origins = CapturedOrigins {
            owner: Owner {
                session: "ses_1".into(),
                revision: 1,
                generation: 1,
            },
            partial: false,
            groups: vec![
                Group {
                    message: "m-u1".into(),
                    path: "a.rs".into(),
                    status: "modified".into(),
                    additions: 2,
                    deletions: 1,
                    files: vec![
                        File {
                            path: "src/a.rs".into(),
                            patch: Some("@@ -1,1 +1,2 @@\n-old\n+new\n+more\n".into()),
                        },
                        File {
                            path: "src/a.rs".into(),
                            patch: Some("@@ -1,1 +1,1 @@\n-x\n+y\n".into()),
                        },
                    ],
                },
                Group {
                    message: "orphan".into(),
                    path: "src/b.rs".into(),
                    status: "added".into(),
                    additions: 3,
                    deletions: 0,
                    files: vec![],
                },
            ],
        };
        let files = collect_saved_files(&[u1.clone(), u2], Some(&origins));
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].path, "src/a.rs");
        assert_eq!(files[0].unit_id.as_deref(), Some("u1"));
        assert_eq!((files[0].additions, files[0].deletions), (2, 1));
        assert_eq!(files[1].path, "src/b.rs");
        assert_eq!(files[1].unit_id, None);
        assert_eq!((files[1].additions, files[1].deletions), (3, 0));

        let unit_diff = collect_unit_diff(&u1, Some(&origins));
        assert_eq!(unit_diff.preview_path.as_deref(), Some("src/a.rs"));
        assert!(!unit_diff.excerpt.is_empty());
        assert!(collect_saved_files(&[u1], None).is_empty());
    }

    #[test]
    fn zoom_controls_prompt_diff_and_saved_file_limits() {
        assert_eq!(Zoom::Overview.prompt_lines(), 2);
        assert_eq!(Zoom::Overview.patch_limit(), 0);
        assert_eq!(Zoom::Reading.prompt_lines(), 4);
        assert_eq!(Zoom::Reading.patch_limit(), 8);
        assert_eq!(Zoom::Reading.saved_file_limit(), 6);
        assert_eq!(Zoom::Detail.prompt_lines(), 8);
        assert_eq!(Zoom::Detail.patch_limit(), 16);
        assert_eq!(Zoom::Detail.saved_file_limit(), 12);
    }

    #[test]
    fn subagents_and_gates_come_only_from_matching_board_group() {
        let prompt = |id: &str, created| Message {
            id: id.into(),
            created,
            streaming: false,
            author: "You".into(),
            text: "Check".into(),
            from_user: true,
            delivery: DeliveryStatus::Read,
            parts: vec![],
            rating: None,
        };
        let units = atelier::units(&[prompt("previous", 1), prompt("a", 100)], false);
        let board = atelier::board(&atelier::Input {
            session: Some("root"),
            units: &units,
            children: &[
                ui::TeamChild {
                    session_id: "child-1".into(),
                    title: "Research".into(),
                    created: Some(101),
                    ..Default::default()
                },
                ui::TeamChild {
                    session_id: "unrelated".into(),
                    created: Some(2),
                    ..Default::default()
                },
            ],
            gates: vec![Gate {
                key: "g1".into(),
                kind: "Permission",
                title: "Approve".into(),
                owner: "root".into(),
            }],
            origins: None,
            older_history: false,
            picked: None,
            live: None,
        });
        assert_eq!(collect_subagents(&board, "a").len(), 1);
        assert_eq!(collect_subagents(&board, "a")[0].session_id, "child-1");
        assert_eq!(collect_gates(&board, "a").len(), 1);
        assert_eq!(
            collect_subagents(&board, "previous")[0].session_id,
            "unrelated"
        );
        assert!(collect_gates(&board, "previous").is_empty());
        assert!(collect_subagents(&board, "missing").is_empty());
        assert!(collect_gates(&board, "missing").is_empty());
    }
}

#[cfg(test)]
mod spoken_tests {
    use super::*;
    use crate::gpui_view::spoken_log;

    #[test]
    fn a_board_diff_preview_line_is_heard() {
        spoken_log::take();
        let _path = preview_line("src/app.py".into());
        let _line = preview_line("+new line".into());
        assert_eq!(spoken_log::names(), ["src/app.py", "+new line"]);
    }
}
