use gpui::{ElementId, FontWeight};

use super::*;
use crate::timeline::{self as model, Event, State as Phase, Timeline};

const ROW_GAP: f32 = 20.;
const PAD: f32 = 14.;
const GUTTER: f32 = 88.;
const LEFT: f32 = 112.;
const LANE_GAP: f32 = 26.;
const NODE_DY: f32 = 30.;
const CARD_HEIGHT: f32 = 60.;
const CURVE: f32 = 30.;
const TAIL: f32 = 40.;
const EVIDENCE_GAP: f32 = 8.;
const STACK_PAD: f32 = 8.;
const CONTEXT_ROWS: f32 = 4.;
pub(in crate::gpui_host) const CONTEXT_TRACK: f32 =
    STACK_PAD + PAD + CONTEXT_ROWS * CARD_HEIGHT + (CONTEXT_ROWS - 1.) * EVIDENCE_GAP;

fn lane_x(lane: usize) -> f32 {
    LEFT + lane as f32 * LANE_GAP
}

fn card_x(lanes: usize) -> f32 {
    lane_x(lanes - 1) + 30.
}

fn color_of(state: Phase, palette: ShellPalette) -> u32 {
    match state {
        Phase::Done => palette.success_graphic,
        Phase::Running => palette.accent_graphic,
        Phase::Waiting | Phase::Paused => palette.warning_graphic,
        Phase::Failed => palette.danger_graphic,
        Phase::Interrupted => palette.secondary_ink,
    }
}

fn ring(window: &mut Window, at: (f32, f32), radius: f32, fill: u32, edge: u32) {
    window.paint_quad(gpui::quad(
        Bounds::new(
            point(px(at.0 - radius), px(at.1 - radius)),
            size(px(radius * 2.), px(radius * 2.)),
        ),
        px(radius),
        rgb(fill),
        px(1.6),
        rgb(edge),
        gpui::BorderStyle::Solid,
    ));
}

fn diamond(window: &mut Window, at: (f32, f32), radius: f32, color: u32) {
    let mut path = gpui::PathBuilder::fill();
    path.move_to(point(px(at.0), px(at.1 - radius)));
    path.line_to(point(px(at.0 + radius), px(at.1)));
    path.line_to(point(px(at.0), px(at.1 + radius)));
    path.line_to(point(px(at.0 - radius), px(at.1)));
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, rgb(color));
    }
}

fn thread(window: &mut Window, points: &[(f32, f32)], color: u32, glow: bool) {
    if glow {
        stroke_line(window, points, 7., shell::alpha(color, 0.08));
    }
    stroke_line(window, points, 1.25, rgb(color).into());
}

fn tip(window: &mut Window, from: (f32, f32), to: (f32, f32), color: u32, motion: Motion) -> bool {
    let reach = to.1 - from.1;
    let mask = window.content_mask().bounds.dilate(px(14.));
    if reach <= 0. || px(to.1) < mask.top() || px(from.1) > mask.bottom() {
        return false;
    }
    stroke_line(
        window,
        &[from, to],
        10.,
        shell::alpha(color, 0.07 + 0.09 * motion.breath),
    );
    for (begin, end) in dash_spans(reach, motion.phase) {
        if end > begin {
            stroke_line(
                window,
                &[(from.0, from.1 + begin), (from.0, from.1 + end)],
                2.4,
                rgb(color).into(),
            );
        }
    }
    disc(
        window,
        to,
        9. + 4. * motion.breath,
        shell::alpha(color, 0.12 + 0.16 * motion.breath),
    );
    disc(window, to, 3.6, rgb(color).into());
    true
}

fn fork_curve(from: (f32, f32), to: (f32, f32)) -> Vec<(f32, f32)> {
    let control = |x: f32, y: f32| point(px(x), px(y));
    bezier(
        control(from.0, from.1),
        control(to.0, to.1),
        control(from.0, from.1 + CURVE * 0.7),
        control(to.0, to.1 - CURVE * 0.7),
    )
}

fn paint_graph(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    line: &Timeline,
    tops: &[f32],
    palette: ShellPalette,
    motion: Motion,
) -> bool {
    let mut active = false;
    #[cfg(feature = "visual-fixture")]
    super::super::visual_fixture::record_paint("timeline");
    let origin = (f32::from(bounds.left()), f32::from(bounds.top()));
    let at = |x: f32, y: f32| (origin.0 + x, origin.1 + y);
    let row_y = |index: usize| tops[index] - origin.1 + NODE_DY;
    let bottom = f32::from(bounds.size.height) - 8.;
    let root = lane_x(0);
    let last_on = |lane: usize| {
        line.rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.lane == lane)
            .map(|(index, _)| index)
            .max()
    };
    let mut reach = last_on(0).map_or(PAD, row_y);
    for lane in &line.lanes {
        if let Some(end) = lane.end
            && line.rows[end].event == Event::Merge
        {
            reach = reach.max(row_y(end) + CURVE);
        }
    }
    if line.rows.len() > 1 {
        let solid = if line.running {
            last_on(0).map_or(PAD, row_y)
        } else {
            reach
        };
        thread(
            window,
            &[at(root, row_y(0)), at(root, solid.max(row_y(0)))],
            palette.field_edge,
            false,
        );
        if line.running {
            active |= tip(
                window,
                at(root, solid),
                at(root, bottom),
                palette.accent_graphic,
                motion,
            );
        }
    }
    for lane in &line.lanes {
        let x = lane_x(line.rows[lane.fork].lane);
        let color = color_of(lane.state, palette);
        let begin = row_y(lane.fork);
        let curve = fork_curve(at(root, begin - CURVE), at(x, begin));
        #[cfg(feature = "visual-fixture")]
        super::super::visual_fixture::record_wire(&format!("tl-lane-{}-fork", lane.fork), &curve);
        thread(window, &curve, color, true);
        match lane.end {
            Some(end) => {
                let finish = row_y(end);
                thread(window, &[at(x, begin), at(x, finish)], color, true);
                if line.rows[end].event == Event::Merge {
                    let back = fork_curve(at(x, finish), at(root, finish + CURVE));
                    #[cfg(feature = "visual-fixture")]
                    super::super::visual_fixture::record_wire(
                        &format!("tl-lane-{}-merge", lane.fork),
                        &back,
                    );
                    thread(window, &back, color, true);
                } else {
                    stroke_line(
                        window,
                        &[at(x - 8., finish), at(x + 8., finish)],
                        3.,
                        rgb(color).into(),
                    );
                }
            }
            None if matches!(lane.state, Phase::Running | Phase::Waiting) => {
                let fork = &line.rows[lane.fork];
                let last = line.rows[lane.fork..]
                    .iter()
                    .take_while(|row| row.unit == fork.unit)
                    .enumerate()
                    .filter(|(_, row)| row.lane == fork.lane)
                    .map(|(i, _)| i + lane.fork)
                    .max();
                let solid = row_y(last.unwrap_or(lane.fork));
                thread(window, &[at(x, begin), at(x, solid)], color, true);
                active |= tip(window, at(x, solid), at(x, bottom), color, motion);
            }
            None => {}
        }
    }
    let lanes = model::lane_count(line);
    let card = card_x(lanes);
    for (index, row) in line.rows.iter().enumerate() {
        let x = lane_x(row.lane);
        let y = row_y(index);
        let node = at(x, y);
        let mask = window.content_mask().bounds.dilate(px(16.));
        if px(node.1) < mask.top() || px(node.1) > mask.bottom() {
            continue;
        }
        active |= row.event == Event::Gate;
        let state_color = row
            .state
            .map_or(palette.secondary_ink, |state| color_of(state, palette));
        let leader = if row.event == Event::Gate {
            let wire = (0..=16)
                .map(|step| {
                    let t = step as f32 / 16.;
                    at(x + 12. + (card - 8. - x - 12.) * t, y)
                })
                .collect::<Vec<_>>();
            paint_pending(window, &row.key, &wire, palette, motion);
            None
        } else {
            Some(at(x + 10., y))
        };
        if let Some(from) = leader {
            stroke_line(
                window,
                &[from, at(card - 8., y)],
                1.,
                shell::alpha(palette.field_edge, 0.7),
            );
        }
        match row.event {
            Event::Prompt => {
                disc(window, node, 9., shell::alpha(palette.accent_graphic, 0.16));
                disc(window, node, 5.5, rgb(palette.accent_graphic).into());
            }
            Event::Fork => ring(window, node, 5., palette.sheet, state_color),
            Event::Tool => ring(window, node, 5., palette.sheet, palette.tool_graphic),
            Event::Artifact => window.paint_quad(gpui::quad(
                Bounds::new(
                    point(px(node.0 - 5.), px(node.1 - 5.)),
                    size(px(10.), px(10.)),
                ),
                px(2.5),
                rgb(palette.sheet),
                px(1.6),
                rgb(palette.note_graphic),
                gpui::BorderStyle::Solid,
            )),
            Event::Gate => {
                disc(
                    window,
                    node,
                    10. + 4. * motion.breath,
                    shell::alpha(palette.warning_graphic, 0.12 + 0.2 * motion.breath),
                );
                diamond(window, node, 7., palette.warning_graphic);
            }
            Event::Merge => ring(window, node, 4., palette.sheet, state_color),
            Event::Cap => disc(window, node, 4., rgb(state_color).into()),
            Event::Reply => disc(window, node, 4.5, rgb(palette.ink).into()),
        }
    }
    active
}

fn kicker_color(event: Event, state: Option<Phase>, palette: ShellPalette) -> u32 {
    match event {
        Event::Prompt => palette.current_ink,
        Event::Gate => palette.warning_ink,
        Event::Artifact => palette.note_graphic,
        Event::Tool => palette.tool_graphic,
        Event::Cap if state == Some(Phase::Interrupted) => palette.secondary_ink,
        Event::Cap => palette.danger_ink,
        _ if state == Some(Phase::Running) => palette.current_ink,
        _ => state.map_or(palette.tertiary_ink, |state| color_of(state, palette)),
    }
}

fn focus_key(row: &model::Row) -> String {
    if row.shell_part.is_some() {
        row.key.clone()
    } else if let Some(owner) = &row.gate_owner {
        format!("timeline-{owner}-{}", row.key)
    } else {
        format!(
            "timeline-{}-{:?}-{}-{:?}",
            row.unit, row.event, row.key, row.artifact
        )
    }
}

impl Desktop {
    pub(in crate::gpui_host) fn track_timeline_attempts(&mut self, line: &Timeline, cx: &mut App) {
        let keys = line.rows.iter().map(focus_key).collect::<HashSet<_>>();
        let origin = self.atelier_return.as_ref().map(|(_, key)| key);
        self.atelier_sheets
            .retain(|key, _| keys.contains(key) || Some(key) == origin);
        for key in keys {
            self.atelier_sheets
                .entry(key)
                .or_insert_with(|| cx.focus_handle().tab_stop(true));
        }
    }

    pub(super) fn timeline_index(
        &self,
        line: &Timeline,
        width: f32,
        palette: ShellPalette,
    ) -> AnyElement {
        let entries = line
            .rows
            .iter()
            .filter(|row| row.event == Event::Prompt)
            .rev()
            .map(|row| {
                let sender = self.sender.clone();
                let action = reading::open_event(row);
                let title = view::safe_text(&row.title);
                let label = format!("Open prompt: {title}");
                crate::gpui_view::action_button_with_body(
                    format!("atelier-timeline-index-{}", row.key),
                    div()
                        .flex()
                        .flex_col()
                        .w_full()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(14.))
                                .line_clamp(2)
                                .text_color(rgb(palette.ink))
                                .child(title),
                        )
                        .children(row.summary.as_deref().map(|summary| {
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(rgb(palette.secondary_ink))
                                .child(view::safe_text(summary))
                        })),
                    label,
                    None,
                    Rc::new(move || {
                        let _ = sender.try_send(action.clone());
                    }),
                )
                .w_full()
                .flex_none()
                .border_l_1()
                .border_color(rgb(palette.accent_graphic))
                .rounded_none()
                .px_3()
                .py(px(6.))
            });
        div()
            .id("atelier-timeline-index")
            .debug_selector(|| "atelier-timeline-index".into())
            .absolute()
            .top(px(8.))
            .bottom(px(8.))
            .left(px(16.))
            .w(px(width))
            .flex()
            .flex_col()
            .gap(px(10.))
            .overflow_y_scroll()
            .role(Role::Group)
            .aria_label("Timeline prompts")
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.ink))
                    .child("Timeline"),
            )
            .children(entries)
            .into_any_element()
    }

    pub(super) fn atelier_chronology(
        &self,
        line: &Timeline,
        gates: &[RequestKey],
        decision: &mut Option<Stateful<Div>>,
        palette: ShellPalette,
        animate: bool,
    ) -> AnyElement {
        let Some(unit) = line.rows.last().map(|row| &row.unit) else {
            return div().into_any_element();
        };
        let lanes = model::lane_count(line);
        let card_left = card_x(lanes);
        let live = line.running
            || line.rows.iter().any(|row| row.event == Event::Gate)
            || line.lanes.iter().any(|lane| lane.state == Phase::Running);
        let animate = animate && live;
        let active = self
            .request
            .as_ref()
            .filter(|editor| editor.docked)
            .map(|editor| &editor.key)
            .or(self.collapsed_decision.as_ref());
        let tops = Rc::new(RefCell::new(vec![0.; line.rows.len()]));
        let positions = tops.clone();
        let timeline_scroll = self.reading.timeline_scroll.clone();
        let scroll = self.atelier_timeline_scroll.clone();
        let follow = self.reading.follows_tail();
        let focused_row = Rc::new(Cell::new(None));
        let focused = focused_row.clone();
        let graph = Rc::new(line.clone());
        let visible = Rc::new(Cell::new(false));
        let painted = visible.clone();
        let painter = move |motion: Motion| {
            let active = painted.clone();
            let graph = graph.clone();
            let positions = positions.clone();
            let timeline_scroll = timeline_scroll.clone();
            let scroll = scroll.clone();
            let focused = focused.clone();
            drawing(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    active.set(paint_graph(
                        window,
                        bounds,
                        &graph,
                        &positions.borrow(),
                        palette,
                        motion,
                    ));
                    if timeline_scroll.borrow_mut().adjust(
                        &graph,
                        &positions.borrow(),
                        &scroll,
                        follow,
                        focused.take(),
                    ) {
                        window.on_next_frame(|window, _| window.refresh());
                    }
                },
            )
            .absolute()
            .inset_0()
        };
        let threads = if animate {
            let frame = painter.clone();
            motion::pulse(
                ElementId::Name(format!("timeline-threads-{unit}").into()),
                Some(visible),
                move |delta| {
                    frame(Motion {
                        progress: 1.,
                        phase: delta * MARCH_PERIODS * (DASH + GAP),
                        breath: motion::breath(delta),
                        cycle: Some(delta),
                    })
                },
            )
        } else {
            painter(CALM).into_any_element()
        };
        let mut graph = div()
            .id("atelier-timeline-graph")
            .scene_probe("atelier-timeline-graph")
            .relative()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(if self.evidence.selected.is_some() {
                EVIDENCE_GAP
            } else {
                ROW_GAP
            }))
            .pt(px(PAD))
            .pb(px(PAD + TAIL))
            .child(threads);
        let selection = self.reading.selected(line);
        for (index, row) in line.rows.iter().enumerate() {
            let selected = if !self.reading.right
                && let Some(key) = &self.evidence.selected
            {
                row.shell_part.is_some() && row.key == *key
            } else {
                selection == Some(row)
            };
            let tx = self.sender.clone();
            let action = if let Some(owner) = &row.gate_owner {
                gates
                    .iter()
                    .find(|gate| {
                        &gate.owner_session_id == owner
                            && row.key.strip_prefix("gate:") == Some(gate.id.as_str())
                    })
                    .cloned()
                    .map(Action::AtelierGate)
            } else {
                Some(if self.reading.right {
                    Action::Reading(crate::gpui_host::reading::Action::Select(row.into()))
                } else {
                    reading::open_event(row)
                })
            };
            let editor = match &action {
                Some(Action::AtelierGate(key)) if Some(key) == active => decision.take(),
                _ => None,
            };
            let embedded = editor.is_some();
            let label = [
                Some(row.kicker.as_str()),
                Some(&row.title),
                row.summary.as_deref(),
                row.state.map(model::pill_label),
                (!embedded).then_some(if row.event == Event::Gate {
                    "Open decision"
                } else if self.reading.right {
                    "Inspect event"
                } else {
                    "Open in Focus Sheet"
                }),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(", ");
            let color = kicker_color(row.event, row.state, palette);
            let card = div()
                .scene_probe(&format!("atelier-tl-card-{index}"))
                .flex()
                .flex_col()
                .justify_center()
                .gap(px(2.))
                .flex_1()
                .min_w_0()
                .when(!embedded, |card| card.h(px(CARD_HEIGHT)).px_3())
                .rounded(px(8.))
                .when(selected, |card| {
                    card.relative()
                        .scene_probe("reading-selected")
                        .when_some(row.shell_part.as_ref(), |card, part| {
                            card.scene_probe(&format!("selected-{part}"))
                        })
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .top_1()
                                .bottom_1()
                                .w(px(3.))
                                .bg(rgb(palette.accent_graphic)),
                        )
                })
                .bg(rgb(if selected || row.state == Some(Phase::Running) {
                    palette.current
                } else {
                    palette.sheet
                }))
                .border_1()
                .border_color(rgb(if row.event == Event::Gate {
                    palette.warning_graphic
                } else {
                    palette.divider
                }))
                .shadow(shell::paper_shadow(palette));
            let card = if let Some(editor) = editor {
                card.child(editor.w_full())
            } else {
                card.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(palette.ink))
                                .when(row.event == Event::Tool, |title| {
                                    title.font_weight(FontWeight::SEMIBOLD).text_size(px(14.))
                                })
                                .child(view::safe_text(&row.title)),
                        )
                        .children(row.state.filter(|_| row.event != Event::Gate).map(|state| {
                            let ink = match state {
                                Phase::Running => palette.current_ink,
                                Phase::Done => palette.success_ink,
                                Phase::Waiting | Phase::Paused => palette.warning_ink,
                                Phase::Failed => palette.danger_ink,
                                Phase::Interrupted => palette.secondary_ink,
                            };
                            shell::state_mark(
                                model::pill_label(state),
                                ink,
                                color_of(state, palette),
                            )
                        })),
                )
                .child(
                    shell::mono()
                        .truncate()
                        .text_size(px(11.))
                        .text_color(rgb(palette.tertiary_ink))
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_none()
                                        .text_color(rgb(color))
                                        .child(row.kicker.clone()),
                                )
                                .children(row.summary.as_ref().map(|summary| {
                                    div().truncate().child(view::safe_text(summary))
                                })),
                        ),
                )
            };
            let card = if row.event == Event::Gate {
                let edge = palette;
                let wrap = div().flex().flex_1().min_w_0().rounded(px(8.)).child(card);
                if animate {
                    motion::pulse_sheet(
                        wrap,
                        ElementId::Name(format!("timeline-gate-{}", row.key).into()),
                        move |wrap, delta| {
                            wrap.shadow(shell::gate_glow(
                                edge.warning_graphic,
                                motion::breath(delta),
                            ))
                        },
                    )
                } else {
                    wrap.shadow(shell::gate_glow(edge.warning_graphic, RESTING_BREATH))
                        .into_any_element()
                }
            } else {
                card.into_any_element()
            };
            let record = tops.clone();
            let keyboard = action.clone();
            let sender = tx.clone();
            let id = focus_key(row);
            let focus = self.atelier_sheets.get(&id);
            let handle = focus.cloned();
            let focused = focused_row.clone();
            let selectable = row.event != Event::Gate;
            graph = graph.child(
                div()
                    .id(format!("atelier-tl-{id}"))
                    .scene_probe(&format!("atelier-event-{}", row.key))
                    .scene_probe(&format!("atelier-tl-row-{index}"))
                    .aria_label(view::safe_text(&label))
                    .relative()
                    .w_full()
                    .flex_none()
                    .flex()
                    .items_start()
                    .rounded(px(10.))
                    .child(
                        drawing(
                            move |bounds, window, _| {
                                record.borrow_mut()[index] = f32::from(bounds.top());
                                if window.last_input_was_keyboard()
                                    && handle
                                        .as_ref()
                                        .is_some_and(|focus| focus.is_focused(window))
                                {
                                    focused.set(Some((index, f32::from(bounds.size.height))));
                                }
                            },
                            |_, (), _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .when(embedded, |row| row.role(Role::Group))
                    .when(!embedded, |row| {
                        row.role(Role::Button)
                            .focusable()
                            .tab_stop(true)
                            .when_some(focus, |row, focus| row.track_focus(focus))
                            .when(selectable, |row| {
                                row.aria_toggled(if selected {
                                    gpui::Toggled::True
                                } else {
                                    gpui::Toggled::False
                                })
                            })
                            .cursor_pointer()
                            .hover(move |style| style.bg(shell::alpha(palette.hover, 0.4)))
                            .focus_visible(move |style| style.shadow(shell::glow(palette)))
                            .on_key_down(move |event, window, cx| {
                                if event.keystroke.modifiers != Default::default() {
                                    return;
                                }
                                match event.keystroke.key.as_str() {
                                    "enter" | "space" => {
                                        if let Some(action) = &keyboard {
                                            let _ = sender.try_send(action.clone());
                                        }
                                    }
                                    "up" => window.focus_prev(cx),
                                    "down" => window.focus_next(cx),
                                    _ => return,
                                }
                                cx.stop_propagation();
                            })
                            .on_click(move |event, _, cx| {
                                if !event.is_keyboard()
                                    && let Some(action) = &action
                                {
                                    let _ = tx.try_send(action.clone());
                                }
                                cx.stop_propagation();
                            })
                    })
                    .child(
                        shell::mono()
                            .flex_none()
                            .w(px(GUTTER))
                            .pr_2()
                            .pt(px(NODE_DY - 8.))
                            .text_right()
                            .text_size(px(11.))
                            .text_color(rgb(palette.tertiary_ink))
                            .children(row.offset.map(model::offset_label)),
                    )
                    .child(div().flex_none().w(px(card_left - GUTTER)))
                    .child(card),
            );
        }
        graph
            .children(gpui_view::intelligent::timeline_cards(
                &self.transcript_ui,
                card_left,
                palette,
                {
                    let tx = self.sender.clone();
                    std::rc::Rc::new(move || {
                        let _ = tx.try_send(Action::AtelierView(crate::atelier::View::Focus));
                    })
                },
            ))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presentation::shell_palette;

    #[test]
    fn a_waiting_gate_reads_as_attention_and_only_a_failure_reads_as_danger() {
        let palette = shell_palette("dark", true);
        assert_eq!(color_of(Phase::Waiting, palette), palette.warning_graphic);
        assert_eq!(color_of(Phase::Paused, palette), palette.warning_graphic);
        assert_eq!(
            kicker_color(Event::Gate, None, palette),
            palette.warning_ink
        );
        assert_eq!(color_of(Phase::Failed, palette), palette.danger_graphic);
        assert_eq!(kicker_color(Event::Cap, None, palette), palette.danger_ink);
    }
}
