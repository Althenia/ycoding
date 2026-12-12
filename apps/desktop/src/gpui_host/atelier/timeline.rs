//! The Timeline view: a river of the resident prompt units over a git-graph chronology of the
//! selected one. Threads, forks and nodes are painted; cards and the river are real elements,
//! so every event is a focusable button that opens the unit in the Focus Sheet.

use gpui::{Context, ElementId, FontWeight, Render, linear_color_stop, linear_gradient};

use super::*;
use crate::timeline::{self as model, Event, State as Phase, Timeline};

const ROW: f32 = 52.;
const PAD: f32 = 14.;
const GUTTER: f32 = 60.;
const LEFT: f32 = 78.;
const LANE_GAP: f32 = 26.;
const NODE_DY: f32 = 21.;
const CARD_HEIGHT: f32 = 42.;
const CURVE: f32 = 30.;
const TAIL: f32 = 40.;

fn lane_x(lane: usize) -> f32 {
    LEFT + lane as f32 * LANE_GAP
}

fn row_y(row: usize) -> f32 {
    PAD + row as f32 * ROW + NODE_DY
}

fn card_x(lanes: usize) -> f32 {
    lane_x(lanes - 1) + 30.
}

fn graph_height(rows: usize) -> f32 {
    PAD * 2. + rows as f32 * ROW + TAIL
}

fn color_of(state: Phase, palette: ShellPalette) -> u32 {
    match state {
        Phase::Done => palette.success_graphic,
        Phase::Running => palette.accent_graphic,
        Phase::Waiting | Phase::Failed => palette.danger_graphic,
        Phase::Interrupted => palette.secondary_ink,
    }
}

struct Tip {
    text: SharedString,
    palette: ShellPalette,
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        div()
            .max_w(px(320.))
            .px_3()
            .py_2()
            .rounded(px(8.))
            .bg(rgb(palette.sheet))
            .border_1()
            .border_color(rgb(palette.divider))
            .shadow(shell::raised(palette))
            .text_size(px(12.))
            .text_color(rgb(palette.ink))
            .child(self.text.clone())
    }
}

fn sheen(delta: f32) -> gpui::Canvas<()> {
    drawing(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let center = -40. + delta * (width + 80.);
            for step in -5_i32..=5 {
                let fade = 1. - step.unsigned_abs() as f32 / 6.;
                let from = (center + step as f32 * 6. - 3.).max(0.);
                let to = (center + step as f32 * 6. + 3.).min(width);
                if to <= from {
                    continue;
                }
                window.paint_quad(gpui::quad(
                    Bounds::new(
                        point(bounds.origin.x + px(from), bounds.origin.y),
                        size(px(to - from), px(height)),
                    ),
                    px(0.),
                    shell::alpha(0xffffff, 0.2 * fade),
                    px(0.),
                    gpui::transparent_black(),
                    gpui::BorderStyle::Solid,
                ));
            }
        },
    )
    .absolute()
    .inset_0()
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
    stroke_line(window, points, 2., shell::alpha(color, 0.9));
}

fn tip(window: &mut Window, from: (f32, f32), to: (f32, f32), color: u32, motion: Motion) {
    let reach = to.1 - from.1;
    if reach <= 0. {
        return;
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
    origin: (f32, f32),
    line: &Timeline,
    palette: ShellPalette,
    motion: Motion,
) {
    #[cfg(feature = "visual-fixture")]
    super::super::visual_fixture::record_paint("timeline");
    let at = |x: f32, y: f32| (origin.0 + x, origin.1 + y);
    let bottom = graph_height(line.rows.len()) - 8.;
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
            tip(
                window,
                at(root, solid),
                at(root, bottom),
                palette.accent_graphic,
                motion,
            );
        }
    }
    for (index, lane) in line.lanes.iter().enumerate() {
        let x = lane_x(index + 1);
        let color = color_of(lane.state, palette);
        let begin = row_y(lane.fork);
        let curve = fork_curve(at(root, begin - CURVE), at(x, begin));
        #[cfg(feature = "visual-fixture")]
        super::super::visual_fixture::record_wire(&format!("tl-lane-{}-fork", index + 1), &curve);
        thread(window, &curve, color, true);
        match lane.end {
            Some(end) => {
                let finish = row_y(end);
                thread(window, &[at(x, begin), at(x, finish)], color, true);
                if line.rows[end].event == Event::Merge {
                    let back = fork_curve(at(x, finish), at(root, finish + CURVE));
                    #[cfg(feature = "visual-fixture")]
                    super::super::visual_fixture::record_wire(
                        &format!("tl-lane-{}-merge", index + 1),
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
            None => {
                let solid = last_on(index + 1).map_or(begin, row_y);
                thread(window, &[at(x, begin), at(x, solid)], color, true);
                tip(window, at(x, solid), at(x, bottom), color, motion);
            }
        }
    }
    let lanes = line.lanes.len() + 1;
    let card = card_x(lanes);
    for (index, row) in line.rows.iter().enumerate() {
        let x = lane_x(row.lane);
        let y = row_y(index);
        let node = at(x, y);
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
                    shell::alpha(palette.danger_graphic, 0.12 + 0.2 * motion.breath),
                );
                diamond(window, node, 7., palette.danger_graphic);
            }
            Event::Merge => ring(window, node, 4., palette.sheet, state_color),
            Event::Cap => disc(window, node, 4., rgb(state_color).into()),
            Event::Reply => disc(window, node, 4.5, rgb(palette.ink).into()),
        }
    }
}

fn kicker_color(event: Event, state: Option<Phase>, palette: ShellPalette) -> u32 {
    match event {
        Event::Prompt => palette.accent_graphic,
        Event::Gate => palette.danger_ink,
        Event::Artifact => palette.note_graphic,
        Event::Tool => palette.tool_graphic,
        Event::Cap => palette.danger_ink,
        _ => state.map_or(palette.tertiary_ink, |state| color_of(state, palette)),
    }
}

impl Desktop {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn atelier_river(
        &self,
        line: &Timeline,
        model: &Canvas,
        units: &[atelier::Unit],
        older: Option<Stateful<Div>>,
        gates: &[RequestKey],
        palette: ShellPalette,
        animate: bool,
    ) -> impl IntoElement {
        let unit_at = |index: usize| (index + 1 != units.len()).then(|| units[index].id.clone());
        let neighbors = model.index.map(|index| {
            (
                index.checked_sub(1).map(unit_at),
                (index + 1 < units.len()).then(|| unit_at(index + 1)),
            )
        });
        let tx = self.sender.clone();
        let mut track = div()
            .id("atelier-timeline-units")
            .relative()
            .flex()
            .items_center()
            .min_w_0()
            .flex_1()
            .h(px(40.))
            .children(older);
        for segment in &line.segments {
            let picked = Some(segment.index) == model.index;
            let color = color_of(segment.state, palette);
            let tx = self.sender.clone();
            let target = unit_at(segment.index);
            let label = format!("{} · {}", segment.title, model::pill_label(segment.state));
            let detail = [
                Some(model::pill_label(segment.state).to_owned()),
                Some(format!("{} steps", segment.steps)),
                segment.duration.map(crate::team::duration),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
            let tip_text: SharedString = format!("{}\n{detail}", segment.title).into();
            let mut face = div()
                .relative()
                .size_full()
                .flex()
                .items_center()
                .gap_2()
                .px_2();
            face = face
                .child(
                    shell::mono()
                        .flex_none()
                        .text_size(px(10.))
                        .text_color(shell::alpha(palette.ink, 0.55))
                        .child(format!("{:02}", segment.index + 1)),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(rgb(palette.ink))
                        .child(segment.title.clone()),
                );
            let overlay = match segment.state {
                Phase::Running if animate => Some(motion::pulse(
                    sheen(0.4),
                    ElementId::Name(format!("river-sheen-{}", segment.index).into()),
                    sheen,
                )),
                Phase::Waiting if animate => Some(motion::breathe(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(shell::alpha(palette.danger_graphic, 0.28)),
                    ElementId::Name(format!("river-breath-{}", segment.index).into()),
                )),
                _ => None,
            };
            let fill = match segment.state {
                Phase::Running => linear_gradient(
                    90.,
                    linear_color_stop(shell::alpha(color, 0.30), 0.),
                    linear_color_stop(shell::alpha(color, 0.66), 1.),
                ),
                Phase::Waiting | Phase::Failed => linear_gradient(
                    90.,
                    linear_color_stop(shell::alpha(color, 0.1), 0.),
                    linear_color_stop(shell::alpha(color, 0.22), 1.),
                ),
                _ => linear_gradient(
                    90.,
                    linear_color_stop(shell::alpha(color, 0.16), 0.),
                    linear_color_stop(shell::alpha(color, 0.26), 1.),
                ),
            };
            let button = gpui_view::action_button_with_body(
                format!("atelier-timeline-{}", segment.index),
                face.children(overlay),
                label,
                Some(picked),
                Rc::new(move || {
                    let _ = tx.try_send(Action::AtelierUnit(target.clone()));
                }),
            )
            .w_full()
            .h(px(if picked { 38. } else { 32. }))
            .px_0()
            .py_0()
            .overflow_hidden()
            .rounded(px(7.))
            .border_1()
            .border_color(shell::alpha(color, if picked { 0.95 } else { 0.5 }))
            .bg(fill)
            .when(picked, |button| button.shadow(shell::gate_glow(color, 0.2)))
            .hover(move |style| style.border_color(rgb(color)))
            .tooltip(move |_, cx| {
                cx.new(|_| Tip {
                    text: tip_text.clone(),
                    palette,
                })
                .into()
            });
            track = track.child(
                div()
                    .w(gpui::relative(segment.share))
                    .min_w(px(28.))
                    .px(px(2.))
                    .child(button),
            );
        }
        if line.running
            || line
                .segments
                .last()
                .is_some_and(|last| last.state == Phase::Waiting)
        {
            let now = div()
                .absolute()
                .right(px(-1.))
                .top(px(3.))
                .bottom(px(3.))
                .w(px(3.))
                .rounded_full()
                .bg(rgb(palette.accent_graphic))
                .shadow(shell::gate_glow(palette.accent_graphic, 0.5));
            track = track.child(if animate {
                motion::breathe(now, ElementId::Name("river-now".into()))
            } else {
                now.into_any_element()
            });
        }
        div()
            .id("atelier-timeline")
            .scene_probe("atelier-timeline")
            .role(Role::Group)
            .aria_label("Prompt timeline")
            .on_key_down(move |event, _, _| {
                let target = match (event.keystroke.key.as_str(), &neighbors) {
                    ("left", Some((Some(previous), _))) => previous.clone(),
                    ("right", Some((_, Some(next)))) => next.clone(),
                    _ => return,
                };
                let _ = tx.try_send(Action::AtelierUnit(target));
            })
            .flex()
            .items_center()
            .min_w_0()
            .gap_2()
            .flex_none()
            .mx_4()
            .px_3()
            .py_1()
            .rounded(px(12.))
            .bg(rgb(palette.sheet))
            .border_1()
            .border_color(rgb(palette.divider))
            .shadow(shell::raised(palette))
            .child(track)
            .children(self.atelier_gate_jump(gates, palette))
    }

    pub(super) fn atelier_chronology(
        &self,
        line: &Timeline,
        palette: ShellPalette,
        animate: bool,
    ) -> AnyElement {
        let Some(unit) = line.unit.clone() else {
            return div().into_any_element();
        };
        let lanes = model::lane_count(line);
        let card_left = card_x(lanes);
        let live = line.running
            || line.rows.iter().any(|row| row.event == Event::Gate)
            || line.lanes.iter().any(|lane| lane.state == Phase::Running);
        let animate = animate && live;
        let graph = Rc::new(line.clone());
        let painter = move |motion: Motion| {
            let graph = graph.clone();
            drawing(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    paint_graph(
                        window,
                        (f32::from(bounds.origin.x), f32::from(bounds.origin.y)),
                        &graph,
                        palette,
                        motion,
                    );
                },
            )
            .absolute()
            .inset_0()
        };
        let threads = if animate {
            let frame = painter.clone();
            motion::pulse(
                painter(CALM),
                ElementId::Name(format!("timeline-threads-{unit}").into()),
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
            .h(px(graph_height(line.rows.len())))
            .child(threads);
        for (index, row) in line.rows.iter().enumerate() {
            let tx = self.sender.clone();
            let (unit, key) = (unit.clone(), row.key.clone());
            let label = [
                Some(row.kicker.as_str()),
                Some(&row.title),
                row.summary.as_deref(),
                row.state.map(model::pill_label),
                Some("Open in Focus Sheet"),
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
                .h(px(CARD_HEIGHT))
                .px_3()
                .rounded(px(9.))
                .bg(rgb(palette.sheet))
                .border_1()
                .border_color(rgb(if row.event == Event::Gate {
                    palette.danger_graphic
                } else {
                    palette.divider
                }))
                .shadow(shell::soft(palette))
                .child(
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
                                Phase::Failed | Phase::Waiting => palette.danger_ink,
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
                        .text_size(px(10.5))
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
                );
            let card = if row.event == Event::Gate {
                let edge = palette;
                let wrap = div().flex().flex_1().min_w_0().rounded(px(9.)).child(card);
                if animate {
                    motion::pulse_sheet(
                        wrap,
                        ElementId::Name(format!("timeline-gate-{}", row.key).into()),
                        move |wrap, delta| {
                            wrap.shadow(shell::gate_glow(
                                edge.danger_graphic,
                                motion::breath(delta),
                            ))
                        },
                    )
                } else {
                    wrap.shadow(shell::gate_glow(edge.danger_graphic, RESTING_BREATH))
                        .into_any_element()
                }
            } else {
                card.into_any_element()
            };
            graph = graph.child(
                div()
                    .id(format!("atelier-tl-row-{index}"))
                    .scene_probe(&format!("atelier-tl-row-{index}"))
                    .role(Role::Button)
                    .aria_label(view::safe_text(&label))
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(PAD + index as f32 * ROW))
                    .h(px(ROW - 4.))
                    .flex()
                    .items_start()
                    .rounded(px(10.))
                    .hover(move |style| style.bg(shell::alpha(palette.hover, 0.4)))
                    .focus_visible(move |style| style.shadow(shell::glow(palette)))
                    .on_click(move |_, _, cx| {
                        let _ = tx.try_send(Action::AtelierSheet(unit.clone(), key.clone()));
                        cx.stop_propagation();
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
        graph.into_any_element()
    }
}
