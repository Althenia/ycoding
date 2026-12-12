use std::collections::HashSet;

use gpui::{Bounds, Pixels, SharedString, Stateful, canvas as drawing, point};

use super::*;
use crate::{
    atelier::{self, Canvas, DiffKind, Direction, Gate, Lane, Placed, Sheet, Status, View},
    presentation::ShellPalette,
};

pub(super) mod living;
mod timeline;

type Geometry = Rc<RefCell<HashMap<String, Bounds<Pixels>>>>;

impl Desktop {
    pub(super) fn atelier_workspace(&self) -> bool {
        self.state.page == Page::Chat
            && self.state.dot_thread.is_none()
            && self.state.chat.session.is_some()
            && matches!(self.pane, Pane::Transcript | Pane::Models)
            && self.chrome_proposal.is_none()
    }

    pub(super) fn atelier_group(
        &mut self,
        state: &State,
        window: &mut Window,
        cx: &mut Context<Root>,
        palette: ShellPalette,
        submit: Rc<dyn Fn(Intent)>,
        composer: AnyElement,
    ) -> AnyElement {
        let confirmed = view::displayable(&state.chat.transcript, &state.connection);
        let units = atelier::units(
            confirmed.map_or(&[], Vec::as_slice),
            state.chat.session.as_ref().is_some_and(|row| row.running),
        );
        let picked = self
            .atelier_unit
            .as_deref()
            .and_then(|id| units.iter().position(|unit| unit.id == id));
        let revision = state.connection.revision();
        let activity = state
            .companion
            .as_ref()
            .filter(|data| {
                state.chat.selected_session.as_ref() == Some(&data.owner.session)
                    && revision.is_none_or(|revision| {
                        revision == data.owner.revision
                            && state.connection.generation == data.owner.generation
                    })
            })
            .and_then(|data| match &data.activity {
                Read::Ready(activity) => Some(
                    activity
                        .children
                        .iter()
                        .cloned()
                        .map(ui::TeamChild::from)
                        .collect::<Vec<_>>(),
                ),
                _ => None,
            });
        let (children, live_children) = activity
            .as_deref()
            .map(|children| (children, revision.is_some()))
            .or_else(|| {
                view::displayable_at(&state.team, &state.connection)
                    .filter(|(team, _)| {
                        state.chat.selected_session.as_ref() == Some(&team.session_id)
                    })
                    .map(|(team, revision)| (team.children.as_slice(), revision.is_some()))
            })
            .unwrap_or_default();
        let newest = self
            .request
            .as_ref()
            .filter(|editor| editor.docked)
            .map(|editor| editor.key.clone())
            .or_else(|| self.collapsed_decision.clone())
            .or_else(|| {
                super::requests::next_dockable_key(
                    state,
                    &self.sent_requests,
                    &self.sent_child_answers,
                )
            })
            .and_then(|key| key.current(state).map(|item| (key, item)));
        let older = state.chat.transcript_pages.as_ref().filter(|history| {
            state.chat.selected_session.as_deref() == Some(history.page.session.as_str())
                && history.page.before.is_some()
                && matches!(&state.chat.transcript, Read::Ready(read) if read.revision == history.revision)
        });
        let mut pending = revision
            .map(|revision| {
                view::dockable_requests(state)
                    .into_iter()
                    .map(|item| (RequestKey::new(revision, item), item))
                    .filter(|(key, _)| {
                        !self.sent_requests.contains(key) && !self.sent_child_answers.contains(key)
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if let Some((key, item)) = &newest
            && !pending.iter().any(|(other, _)| other == key)
        {
            pending.push((key.clone(), item));
        }
        let gate_keys = pending
            .iter()
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        let input = atelier::Input {
            session: state.chat.selected_session.as_deref(),
            units: &units,
            children,
            origins: crate::captured_origin::current(state),
            gates: pending
                .iter()
                .map(|(_, item)| Gate {
                    key: item.id.clone(),
                    kind: view::request_kind_label(&item.kind),
                    title: item.title.clone(),
                    owner: item.owner_session_id.clone(),
                })
                .collect(),
            older_history: older.is_some(),
            picked,
        };
        let model = atelier::canvas(&input);
        let old_button = older.map(|history| {
            let enabled = state.connection.revision() == Some(history.revision)
                && state.connection.generation == history.generation
                && !history.loading;
            let label = if history.loading {
                "Reading history…"
            } else {
                "Older history"
            };
            if enabled && let Some(cursor) = &history.page.before {
                self.button(
                    "atelier-older",
                    label,
                    None,
                    Action::Intent(Intent::MoreTranscript {
                        revision: history.revision,
                        session_id: history.page.session.clone(),
                        cursor: cursor.clone(),
                    }),
                )
            } else {
                gpui_view::disabled_button("atelier-older".into(), label, label.into())
            }
        });
        let measured = self.atelier_floating.clone();
        let floating = measured.get();
        let live = (state.chat.session.as_ref().is_some_and(|row| row.running)
            && gate_keys.is_empty())
        .then(|| {
            self.live_row(
                confirmed.map_or(&[], Vec::as_slice),
                units.last().map(|unit| unit.started),
                palette,
            )
        });
        let footer =
            move |composer: AnyElement, spool: AnyElement, live: Option<AnyElement>, limit: f32| {
                let measured = measured.clone();
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .child(
                        div()
                            .absolute()
                            .top(px(-super::shell::SCRIM_REACH))
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .bg(super::shell::scrim(palette, live.is_some())),
                    )
                    .child(
                        drawing(
                            move |bounds, _, _| measured.set(f32::from(bounds.size.height)),
                            |_, (), _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .child(
                        column().relative().w_full().px_3().pt_2().pb_4().child(
                            column()
                                .w_full()
                                .max_w(px(limit))
                                .mx_auto()
                                .gap_2()
                                .child(spool)
                                .children(live)
                                .child(composer),
                        ),
                    )
            };
        let spool = gpui_view::pending_inputs(state, palette, submit.clone(), &self.transcript_ui)
            .into_any_element();
        let use_canvas = self.atelier_view == View::Canvas
            && model.unit.is_some()
            && state.chat.outbox.is_empty();
        let mut desk = column().relative().flex_1().min_h_0().min_w_0().gap_2();
        let animate = self.appearance.animations && !cx.reduce_motion();
        let transition = self.tab_slide.2;
        let reveal = |surface: Stateful<Div>| {
            if !animate || units.is_empty() {
                return surface.into_any_element();
            }
            let session = state.chat.selected_session.as_deref().unwrap_or_default();
            surface
                .with_animation(
                    gpui::ElementId::NamedInteger(
                        format!("reading-{session}").into(),
                        transition as u64,
                    ),
                    gpui::Animation::new(Duration::from_millis(220))
                        .with_easing(gpui::ease_out_quint()),
                    |surface, delta| surface.opacity(0.65 + 0.35 * delta),
                )
                .into_any_element()
        };
        if use_canvas {
            let width = f32::from(window.viewport_size().width)
                - if self.companion.docked && self.companion.state.open {
                    320.
                } else {
                    0.
                };
            let columns = atelier::columns(width);
            let width = (width - 32.).max(1.);
            let wide = columns.wired();
            let gutter = if wide { 64. } else { 16. };
            let scale = if wide {
                f32::from(self.atelier_zoom) / 100.
            } else {
                1.
            };
            let height = f32::from(window.viewport_size().height);
            let board = atelier::board(&input);
            let main_working = revision.is_some()
                && state.chat.session.as_ref().is_some_and(|row| {
                    row.status_known
                        && row.running
                        && !row.waiting
                        && input.session == Some(row.id.as_str())
                });
            let working = working_agents(&board, &input, main_working, live_children);
            let jump = self.atelier_gate_jump(&gate_keys, palette);
            let dock = if self.decision_dock_open() {
                self.decision_dock(palette, window, cx)
                    .map(IntoElement::into_any_element)
            } else {
                None
            };
            let gate_key = newest.as_ref().map(|(key, _)| key);
            let geometry: Geometry = Default::default();
            self.atelier_sheets.retain(|id, _| {
                board.groups.iter().any(|group| {
                    group
                        .lanes
                        .iter()
                        .any(|(_, entries)| entries.iter().any(|placed| &placed.id == id))
                })
            });
            for placed in board
                .groups
                .iter()
                .flat_map(|group| group.lanes.iter().flat_map(|(_, entries)| entries))
            {
                self.atelier_sheets
                    .entry(placed.id.clone())
                    .or_insert_with(|| cx.focus_handle().tab_stop(true));
            }
            let stage_width = ((width - 2. * gutter).max(1.)) * scale;
            let last = board.groups.len().saturating_sub(1);
            let mut dock = dock;
            let mut groups = Vec::with_capacity(board.groups.len());
            for (position, group) in board.groups.iter().enumerate() {
                let Some(unit) = group.unit.as_ref() else {
                    continue;
                };
                let newest_group = position == last;
                let preview = newest_group
                    .then(|| self.atelier_image(state, unit, cx))
                    .flatten();
                let rows = self.atelier_lanes(
                    group,
                    columns,
                    (if newest_group { dock.take() } else { None }, gate_key),
                    palette,
                    preview,
                    (&geometry, &working),
                );
                let heading = match group.ordinal {
                    Some(ordinal) => format!("PROMPT {ordinal:02}"),
                    None => "PROMPT".into(),
                };
                groups.push(
                    column()
                        .id(format!("atelier-group-{}", unit.id))
                        .scene_probe(&format!("atelier-group-{}", unit.id))
                        .flex_none()
                        .w(px(stage_width))
                        .mx_auto()
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .font_family("Menlo")
                                .text_size(px(11.))
                                .child(
                                    div()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(rgb(palette.accent_graphic))
                                        .child(heading),
                                )
                                .child(
                                    div()
                                        .text_color(rgb(status_color(unit.status, palette)))
                                        .child(unit.status.label().to_uppercase()),
                                )
                                .child(div().flex_1().h(px(1.)).bg(rgb(palette.divider))),
                        )
                        .child(rows),
                );
            }
            let groups_offset = usize::from(old_button.is_some());
            // The newest prompt opens at the top of the viewport and stays anchored there
            // while its cards settle and later prompts arrive, until the reader scrolls,
            // zooms or jumps; the Board never moves the viewport on its own after that.
            if self.atelier_board_newest
                && let Some(unit) = board.groups.last().and_then(|group| group.unit.as_ref())
            {
                *self.atelier_board_anchor.borrow_mut() = Some(unit.id.clone());
                self.atelier_board_newest = false;
            }
            let anchored = self.atelier_board_anchor.borrow().clone();
            if let Some(index) = anchored.and_then(|anchor| {
                board
                    .groups
                    .iter()
                    .position(|group| group.unit.as_ref().is_some_and(|unit| unit.id == anchor))
            }) {
                self.atelier_scroll
                    .scroll_to_top_of_item(groups_offset + index);
            }
            let map = (wide && height >= 640.)
                .then(|| self.atelier_map(&board, gate_keys, geometry.clone(), palette));
            desk = desk.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(gutter))
                    .pt_1()
                    .flex_none()
                    .min_h(px(28.))
                    .child(
                        div()
                            .id("atelier-board-count")
                            .scene_probe("atelier-board-count")
                            .font_family("Menlo")
                            .text_size(px(12.))
                            .text_color(rgb(palette.secondary_ink))
                            .child(format!(
                                "{} {}",
                                board.groups.len(),
                                if board.groups.len() == 1 {
                                    "resident prompt"
                                } else {
                                    "resident prompts"
                                }
                            )),
                    )
                    .children(jump),
            );
            if let Some(error) = older.and_then(|history| history.error.as_ref()) {
                desk = desk.child(
                    div()
                        .id("atelier-history-error")
                        .role(Role::Alert)
                        .px(px(gutter))
                        .child(view::safe_text(error)),
                );
            }
            let wires = wide.then(|| {
                flowing_wires(
                    geometry.clone(),
                    board
                        .groups
                        .iter()
                        .flat_map(|group| &group.links)
                        .map(|link| Wire::new(link, &working))
                        .collect(),
                    palette,
                    self.appearance.animations && !cx.reduce_motion(),
                )
            });
            return desk
                .child(reveal(
                    div()
                        .id("atelier-desk")
                        .scene_probe("atelier-desk")
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .overflow_hidden()
                                .children(wires)
                                .child(chronology(geometry.clone(), board.sequence, palette)),
                        )
                        .child(
                            div()
                                .id("atelier-lanes-scroll")
                                .relative()
                                .size_full()
                                .flex()
                                .flex_col()
                                .gap(px(56. * scale))
                                .pt(px(if wide {
                                    (height * 0.05).clamp(24., 48.)
                                } else {
                                    8.
                                }))
                                .overflow_scroll()
                                .track_scroll(&self.atelier_scroll)
                                .on_scroll({
                                    let anchor = self.atelier_board_anchor.clone();
                                    move |_, _, _| {
                                        anchor.borrow_mut().take();
                                    }
                                })
                                .children(old_button.map(|button| {
                                    div()
                                        .flex_none()
                                        .w(px(stage_width))
                                        .mx_auto()
                                        .font_family("Menlo")
                                        .text_size(px(12.))
                                        .child(button)
                                }))
                                .children(groups)
                                .child(div().flex_none().h(px(floating + 24.))),
                        ),
                ))
                .child(footer(composer, spool, live, (width - 2. * gutter).max(620.)).children(map))
                .into_any_element();
        }
        if let Some((from, _)) = &self.atelier_return {
            let label = from.label();
            desk = desk.child(
                div().w_full().max_w(px(1024.)).mx_auto().child(
                    self.button(
                        "atelier-back",
                        format!("← {label}"),
                        None,
                        Action::AtelierBack,
                    )
                    .aria_label(format!("Back to {label}"))
                    .text_size(px(12.)),
                ),
            );
        }
        if self.atelier_view == View::Timeline && !units.is_empty() {
            let line = crate::timeline::timeline(&model, &units);
            desk = desk.child(self.atelier_river(
                &line, &model, &units, old_button, &gate_keys, palette, animate,
            ));
            if line.unit.is_some() && state.chat.outbox.is_empty() {
                return desk
                    .child(reveal(
                        div()
                            .id("atelier-timeline-stack")
                            .scene_probe("atelier-timeline-stack")
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.atelier_timeline_scroll)
                            .child(
                                div()
                                    .w_full()
                                    .max_w(px(840.))
                                    .mx_auto()
                                    .px_4()
                                    .pt_2()
                                    .pb(px(floating + 16.))
                                    .child(self.atelier_chronology(&line, palette, animate)),
                            ),
                    ))
                    .child(footer(composer, spool, live, f32::MAX))
                    .into_any_element();
            }
        }
        let dock = self.decision_dock(palette, window, cx);
        let mut focused = None;
        if let Some(unit) = model.unit.as_ref()
            && self.atelier_view != View::Canvas
            && state.chat.outbox.is_empty()
            && let Read::Ready(confirmed) = &state.chat.transcript
        {
            let mut display = state.clone();
            display.chat.transcript = Read::Ready(ui::AtRevision {
                revision: confirmed.revision,
                value: confirmed
                    .value
                    .iter()
                    .filter(|message| unit.message_ids.contains(&message.id))
                    .cloned()
                    .filter_map(|mut message| {
                        if !self.atelier_details && !message.from_user {
                            message.parts.retain(|part| {
                                matches!(
                                    part,
                                    ui::MessagePart::Text(_) | ui::MessagePart::Attachment { .. }
                                )
                            });
                        }
                        (!message.text.is_empty() || !message.parts.is_empty()).then_some(message)
                    })
                    .collect(),
            });
            if let Some(history) = &mut display.chat.transcript_history
                && let Read::Ready(notices) = &mut history.notices
            {
                let end = model
                    .index
                    .and_then(|index| units.get(index + 1))
                    .map(|next| next.started as f64);
                notices.retain(|notice| {
                    let created = match notice {
                        ui::TranscriptNotice::Lifecycle(step) => Some(step.created),
                        ui::TranscriptNotice::Recall(record) => record["created"].as_f64(),
                    };
                    created.is_some_and(|created| {
                        created >= unit.started as f64 && end.is_none_or(|end| created < end)
                    })
                });
            }
            if self.atelier_view == View::Timeline {
                display.chat.transcript_pages = None;
            }
            focused = Some(display);
        }
        let tx = self.sender.clone();
        let save = Rc::new(move |revision, session, message, digest| {
            let _ = tx.try_send(Action::Save(revision, session, message, digest));
        });
        desk.child(reveal(
            column()
                .id("atelier-focus-page")
                .scene_probe("atelier-focus-page")
                .relative()
                .w_full()
                .flex_1()
                .min_h_0()
                .px(px(super::shell::margin(f32::from(
                    window.viewport_size().width,
                ))))
                .pt_2()
                .when_some(
                    focused.as_ref().and(model.unit.as_ref()),
                    |reading, unit| {
                        reading.child(
                            gpui_view::conversation_inset().child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(rgb(status_color(unit.status, palette)))
                                            .child(unit.status.label()),
                                    )
                                    .child({
                                        let details = self.atelier_details;
                                        let option = |key, label: &str, selected: bool| {
                                            let tx = self.sender.clone();
                                            let activate: Rc<dyn Fn(&mut App)> =
                                                Rc::new(move |_| {
                                                    if !selected {
                                                        let _ = tx.try_send(Action::AtelierDetails);
                                                    }
                                                });
                                            (key, label.to_owned(), selected, activate)
                                        };
                                        gpui_view::segmented(
                                            "atelier-details",
                                            vec![
                                                option("outcome", "Outcome", !details),
                                                option("all", "All details", details),
                                            ],
                                            24.,
                                            palette,
                                        )
                                        .text_size(px(12.))
                                    }),
                            ),
                        )
                    },
                )
                .child({
                    self.transcript_ui.inset_next_bottom(floating + 16.);
                    let tx = self.sender.clone();
                    gpui_view::focus_sheet(
                        focused.as_ref().unwrap_or(state),
                        focused.is_some().then(|| gpui_view::Folio {
                            model: &model,
                            units: &units,
                            open: Rc::new(move |unit| {
                                let _ = tx.try_send(Action::AtelierUnit(Some(unit)));
                            }),
                        }),
                        dock.map(IntoElement::into_any_element),
                        self.appearance,
                        palette,
                        self.appearance.animations && !cx.reduce_motion(),
                        submit,
                        save,
                        &self.transcript_ui,
                    )
                }),
        ))
        .child(footer(composer, spool, live, f32::MAX))
        .into_any_element()
    }

    fn live_row(
        &self,
        messages: &[ui::Message],
        started: Option<u64>,
        palette: ShellPalette,
    ) -> AnyElement {
        let elapsed = started.and_then(|started| {
            let now = super::shell::now_ms();
            (started > 1_000_000_000_000 && now >= started).then(|| {
                let seconds = (now - started) / 1000;
                format!("{:02}:{:02}", seconds / 60, seconds % 60)
            })
        });
        div()
            .id("atelier-live")
            .scene_probe("atelier-live")
            .role(Role::Status)
            .aria_label("Working")
            .flex()
            .items_center()
            .gap_3()
            .h(px(22.))
            .px_1()
            .child(
                div()
                    .flex_none()
                    .size(px(6.))
                    .rounded_full()
                    .bg(rgb(palette.accent_graphic)),
            )
            .child(super::glow::working(self.glow, palette))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family("Menlo")
                    .text_size(px(12.))
                    .text_color(rgb(palette.secondary_ink))
                    .children(gpui_view::running_tool(messages).map(|label| format!("{label}…"))),
            )
            .children(elapsed.map(|elapsed| {
                div()
                    .flex_none()
                    .font_family("Menlo")
                    .text_size(px(12.))
                    .text_color(rgb(palette.tertiary_ink))
                    .child(elapsed)
            }))
            .into_any_element()
    }

    fn atelier_map(
        &self,
        board: &atelier::Board,
        gates: Vec<RequestKey>,
        geometry: Geometry,
        palette: ShellPalette,
    ) -> Div {
        let zoom = self.atelier_zoom;
        let control = |id: &str, text: &str, label: &str, value: u8, enabled: bool| {
            if enabled {
                self.button(id, text, None, Action::AtelierZoom(value))
                    .aria_label(label)
                    .hover(|style| style.bg(rgb(palette.hover)))
            } else {
                gpui_view::disabled_button(id.into(), text, label.into())
            }
        };
        let points = board
            .groups
            .iter()
            .flat_map(|group| &group.lanes)
            .flat_map(|(lane, entries)| entries.iter().map(|entry| (entry.id.clone(), *lane)))
            .collect::<Vec<_>>();
        let hotspots: Geometry = Default::default();
        let shapes = hotspots.clone();
        let geometry_for_click = geometry.clone();
        let viewport = self.atelier_scroll.clone();
        let scroller = self.atelier_scroll.clone();
        let anchor = self.atelier_board_anchor.clone();
        let tx = self.sender.clone();
        let map = drawing(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let geo = geometry.borrow();
                let mut locations = hotspots.borrow_mut();
                locations.clear();
                let Some(first) = geo.values().next() else {
                    return;
                };
                let (x0, y0, x1, y1) = geo.values().fold(
                    (first.left(), first.top(), first.right(), first.bottom()),
                    |(x0, y0, x1, y1), card| {
                        (
                            x0.min(card.left()),
                            y0.min(card.top()),
                            x1.max(card.right()),
                            y1.max(card.bottom()),
                        )
                    },
                );
                let factor = (f32::from(bounds.size.width) / f32::from((x1 - x0).max(px(1.))))
                    .min(f32::from(bounds.size.height) / f32::from((y1 - y0).max(px(1.))));
                let origin = bounds.origin
                    + point(
                        (bounds.size.width - (x1 - x0) * factor) / 2.,
                        (bounds.size.height - (y1 - y0) * factor) / 2.,
                    );
                for (id, lane) in &points {
                    let Some(card) = geo.get(id) else { continue };
                    let target = Bounds::new(
                        origin + point((card.left() - x0) * factor, (card.top() - y0) * factor),
                        size(
                            (card.size.width * factor).max(px(3.)),
                            (card.size.height * factor).max(px(3.)),
                        ),
                    );
                    let (fill, edge) = match lane {
                        Lane::Prompt => (palette.recess, palette.divider),
                        Lane::Agents => (palette.current, palette.accent_line),
                        Lane::Artifacts => (palette.success_tonal, palette.success_line),
                        Lane::Gate => (palette.danger_tonal, palette.danger_graphic),
                    };
                    window.paint_quad(gpui::fill(target, rgb(edge)));
                    window.paint_quad(gpui::fill(
                        Bounds::new(
                            target.origin + point(px(1.), px(1.)),
                            size(target.size.width - px(2.), target.size.height - px(2.)),
                        ),
                        rgb(fill),
                    ));
                    locations.insert(id.clone(), target);
                }
                let seen = viewport.bounds();
                let top = (seen.top().max(y0) - y0) * factor;
                let bottom = (seen.bottom().min(y1) - y0) * factor;
                if bottom > top {
                    let frame = Bounds::new(
                        origin + point(px(0.), top),
                        size((x1 - x0) * factor, bottom - top),
                    );
                    window.paint_quad(gpui::quad(
                        frame,
                        px(3.),
                        gpui::transparent_black(),
                        px(1.),
                        rgb(palette.focus),
                        gpui::BorderStyle::Solid,
                    ));
                }
            },
        )
        .w_full()
        .h(px(112.));
        column()
            .absolute()
            .right(px(24.))
            .bottom(gpui::relative(1.))
            .mb_2()
            .items_end()
            .gap_2()
            .child(
                div()
                    .id("atelier-minimap")
                    .scene_probe("atelier-minimap")
                    .role(Role::Group)
                    .aria_label("Canvas overview")
                    .w(px(174.))
                    .p_2()
                    .rounded(px(8.))
                    .bg(super::shell::glass_fill(palette))
                    .occlude()
                    .border_1()
                    .border_color(rgb(palette.divider))
                    .shadow(super::shell::glass(palette))
                    .child(map)
                    .on_click(move |event, _, cx| {
                        let location = event.position();
                        let shapes = shapes.borrow();
                        if let Some((id, _)) =
                            shapes.iter().find(|(_, bounds)| bounds.contains(&location))
                        {
                            if let Some(key) = id
                                .strip_prefix("gate:")
                                .and_then(|gate| gates.iter().find(|key| key.id == gate))
                            {
                                let _ = tx.try_send(Action::AtelierGate(key.clone()));
                            } else if let Some(card) = geometry_for_click.borrow().get(id) {
                                anchor.borrow_mut().take();
                                let view = scroller.bounds();
                                let mut offset = scroller.offset();
                                let max = scroller.max_offset();
                                offset.y = (offset.y + view.top() - card.top() + px(24.))
                                    .clamp(-max.y, px(0.));
                                scroller.set_offset(offset);
                                cx.refresh_windows();
                            }
                            cx.stop_propagation();
                        }
                    }),
            )
            .child(
                div()
                    .id("atelier-zoom")
                    .scene_probe("atelier-zoom")
                    .role(Role::Group)
                    .aria_label("Canvas zoom")
                    .flex()
                    .items_center()
                    .gap_1()
                    .p_1()
                    .text_size(px(12.))
                    .font_family("Menlo")
                    .rounded(px(8.))
                    .border_1()
                    .border_color(rgb(palette.divider))
                    .bg(super::shell::glass_fill(palette))
                    .occlude()
                    .shadow(super::shell::glass(palette))
                    .child(control(
                        "atelier-zoom-out",
                        "−",
                        "Zoom out",
                        zoom.saturating_sub(15),
                        zoom > 85,
                    ))
                    .child(control(
                        "atelier-zoom-reset",
                        &format!("{zoom}%"),
                        "Reset zoom",
                        100,
                        zoom != 100,
                    ))
                    .child(control(
                        "atelier-zoom-in",
                        "+",
                        "Zoom in",
                        zoom.saturating_add(15),
                        zoom < 130,
                    )),
            )
    }

    fn keyed_gate(&self, raised: &Gate) -> Option<(RequestKey, Vec<(&'static str, ui::Decision)>)> {
        let key = RequestKey {
            revision: self.state.connection.revision()?,
            owner_session_id: raised.owner.clone(),
            id: raised.key.clone(),
        };
        let item = key.current(&self.state)?;
        item.kind
            .is_gate()
            .then(|| (key, super::requests::allow_decisions(&item.kind)))
    }

    fn atelier_gate_jump(&self, keys: &[RequestKey], palette: ShellPalette) -> Option<AnyElement> {
        let first = keys.first()?;
        let count = keys.len();
        Some(
            self.button(
                "atelier-needs-you",
                format!("▲ Needs you {count}"),
                None,
                Action::AtelierGate(first.clone()),
            )
            .scene_probe(&format!("atelier-needs-you-{count}"))
            .text_size(px(12.))
            .font_family("Menlo")
            .font_weight(gpui::FontWeight::BOLD)
            .px_2()
            .py_1()
            .flex_none()
            .text_color(rgb(palette.danger_ink))
            .rounded(px(6.))
            .hover(move |style| style.bg(rgb(palette.hover)))
            .into_any_element(),
        )
    }

    fn atelier_lanes(
        &mut self,
        model: &Canvas,
        columns: atelier::Columns,
        gate: (Option<AnyElement>, Option<&RequestKey>),
        palette: ShellPalette,
        mut preview: Option<AnyElement>,
        paint: (&Geometry, &HashSet<&str>),
    ) -> Div {
        let (mut gate, key) = gate;
        let (geometry, working) = paint;
        let wide = columns.wired();
        let scale = if wide {
            f32::from(self.atelier_zoom) / 100.
        } else {
            1.
        };
        let mut rows = column().relative().w_full().min_w_0().gap_4();
        let Some(unit) = &model.unit else {
            return rows;
        };
        let child_count = model
            .lanes
            .iter()
            .flat_map(|(_, entries)| entries)
            .map(|entry| match entry.sheet {
                Sheet::Subagent(_) => 1,
                Sheet::More(hidden) => hidden,
                _ => 0,
            })
            .sum::<usize>();
        let placements = if wide {
            vec![vec![
                Lane::Prompt,
                Lane::Agents,
                Lane::Artifacts,
                Lane::Gate,
            ]]
        } else {
            columns.rows(model)
        };
        for line in placements {
            let mut row = div()
                .flex()
                .items_start()
                .w_full()
                .min_w_0()
                .gap(px(if wide { 42. * scale } else { 20. }));
            for lane in line {
                let (weight, offset) = match lane {
                    Lane::Prompt => (1.0, 80.),
                    Lane::Agents => (1.0, 16.),
                    Lane::Artifacts => (1.0, 0.),
                    Lane::Gate => (1.9, 96.),
                };
                let mut track = column().min_w_0().flex_1().gap(px(16. * scale));
                if wide {
                    track = track.flex_grow(weight).mt(px(offset * scale));
                }
                let Some((_, entries)) = model.lanes.iter().find(|(kind, _)| *kind == lane) else {
                    row = row.child(track);
                    continue;
                };
                track = track
                    .scene_probe(lane.label())
                    .when(!wide && self.atelier_view == View::Canvas, |track| {
                        track.child(kicker(lane.label(), palette))
                    });
                for placed in entries {
                    let focus = &self.atelier_sheets[&placed.id];
                    let card = sheet_body(&placed.sheet, unit, child_count, palette, scale);
                    let action = match &placed.sheet {
                        Sheet::Gate(raised) => self.state.connection.revision().map(|revision| {
                            Action::OpenRequest(RequestKey {
                                revision,
                                owner_session_id: raised.owner.clone(),
                                id: raised.key.clone(),
                            })
                        }),
                        Sheet::More(_) => Some(Action::Intent(Intent::Show(Page::Team))),
                        Sheet::Diff { .. } if self.state.connection.revision().is_some() => {
                            Some(Action::Companion(companion::Action::Show(
                                crate::companion::Tab::Changes,
                            )))
                        }
                        _ => Some(Action::AtelierSheet(unit.id.clone(), placed.id.clone())),
                    };
                    let id = placed.id.clone();
                    let record = geometry.clone();
                    #[cfg(feature = "visual-fixture")]
                    let painted = id.clone();
                    let selector = format!("atelier-sheet-{id}");
                    let keyed = match &placed.sheet {
                        Sheet::Gate(raised) => self.keyed_gate(raised),
                        _ => None,
                    };
                    let has_editor = gate.is_some()
                        && keyed.is_none()
                        && matches!(&placed.sheet, Sheet::Gate(raised)
                            if key.is_some_and(|key| key.id == raised.key && key.owner_session_id == raised.owner));
                    let gate_sheet = matches!(placed.sheet, Sheet::Gate(_));
                    let is_working = working.contains(placed.id.as_str());
                    let hue = match &placed.sheet {
                        Sheet::Prompt { .. } => Some(palette.accent_graphic),
                        Sheet::Agent => Some(status_color(unit.status, palette)),
                        Sheet::Subagent(child) => Some(match child.status.as_str() {
                            "running" | "starting" => palette.accent_graphic,
                            "completed" => palette.success_graphic,
                            "failed" | "lost" => palette.danger_graphic,
                            _ => palette.subtle,
                        }),
                        Sheet::Diff { .. } => Some(palette.info_graphic),
                        Sheet::Shells { .. } => Some(palette.tool_graphic),
                        Sheet::More(_) => Some(palette.subtle),
                        Sheet::Gate(_) => None,
                    };
                    let mut paper = column()
                        .id(selector.clone())
                        .scene_probe(&selector)
                        .relative()
                        .min_w_0()
                        .when(!gate_sheet, |paper| {
                            let shadows = move |mut layers: Vec<gpui::BoxShadow>| {
                                if is_working {
                                    layers.push(gpui::BoxShadow {
                                        color: super::shell::alpha(palette.accent_graphic, 0.28),
                                        offset: point(px(0.), px(0.)),
                                        blur_radius: px(8.),
                                        spread_radius: px(1.),
                                        inset: false,
                                    });
                                }
                                layers
                            };
                            paper
                                .rounded(px(8.))
                                .bg(rgb(palette.sheet))
                                .shadow(shadows(super::shell::soft(palette)))
                                .hover(move |style| {
                                    style.shadow(shadows(super::shell::raised(palette)))
                                })
                        })
                        .when(gate_sheet, |paper| {
                            paper
                                .rounded(px(10.))
                                .bg(rgb(palette.sheet))
                                .border_1()
                                .border_color(rgb(super::shell::gate_edge(
                                    palette,
                                    super::shell::GATE_REST_BREATH,
                                )))
                                .shadow(super::shell::gate_glow(
                                    palette.danger_graphic,
                                    super::shell::GATE_REST_BREATH,
                                ))
                        })
                        .when_some(hue, |paper, hue| {
                            paper.child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .top_0()
                                    .bottom_0()
                                    .w(px(3.))
                                    .rounded_l(px(8.))
                                    .bg(rgb(hue)),
                            )
                        });
                    {
                        paper = paper.child(
                            drawing(
                                move |bounds, _, _| {
                                    record.borrow_mut().insert(id.clone(), bounds);
                                },
                                move |_, (), _, _| {
                                    #[cfg(feature = "visual-fixture")]
                                    super::visual_fixture::record_paint(&painted);
                                },
                            )
                            .absolute()
                            .inset_0(),
                        );
                    }
                    let neighbors = [
                        ("left", Direction::Left),
                        ("right", Direction::Right),
                        ("up", Direction::Up),
                        ("down", Direction::Down),
                    ]
                    .into_iter()
                    .filter_map(|(key, direction)| {
                        atelier::neighbor(model, &placed.id, direction).map(|id| (key, id))
                    })
                    .collect::<Vec<_>>();
                    if has_editor {
                        paper = paper.children(gate.take());
                    } else if let (Some((request, decisions)), Sheet::Gate(raised)) =
                        (keyed, &placed.sheet)
                    {
                        let shortcuts = decisions
                            .iter()
                            .filter_map(|(label, decision)| {
                                super::requests::decision_key(label)
                                    .map(|key| (key, decision.clone()))
                            })
                            .collect::<Vec<_>>();
                        let tx = self.sender.clone();
                        let answer = request.clone();
                        let targets = self.atelier_sheets.clone();
                        let mut row = div().flex().flex_wrap().gap_x_3().gap_y_1().min_w_0();
                        for (label, decision) in decisions {
                            let hint = super::requests::decision_key(label).unwrap_or_default();
                            let (tx, answer) = (self.sender.clone(), request.clone());
                            row = row.child(gpui_view::gate_decision(
                                format!("gate-{}-{hint}", raised.key),
                                label,
                                Some(hint),
                                palette,
                                Rc::new(move || {
                                    let _ = tx
                                        .try_send(Action::Answer(answer.clone(), decision.clone()));
                                }),
                            ));
                        }
                        paper = paper
                            .track_focus(focus)
                            .on_key_down(move |event, window, cx| {
                                let stroke = &event.keystroke;
                                if stroke.modifiers != Default::default() {
                                    return;
                                }
                                if let Some((_, decision)) =
                                    shortcuts.iter().find(|(key, _)| *key == stroke.key)
                                {
                                    let _ = tx
                                        .try_send(Action::Answer(answer.clone(), decision.clone()));
                                    cx.stop_propagation();
                                } else if let Some((_, id)) =
                                    neighbors.iter().find(|(key, _)| *key == stroke.key)
                                    && let Some(handle) = targets.get(id)
                                {
                                    window.focus(handle, cx);
                                    cx.stop_propagation();
                                }
                            })
                            .child(gate_header(raised, palette))
                            .child(
                                column()
                                    .gap_3()
                                    .px_4()
                                    .py_3()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .line_clamp(3)
                                            .text_ellipsis()
                                            .px_3()
                                            .py_2()
                                            .rounded(px(6.))
                                            .bg(rgb(palette.recess))
                                            .font_family("Menlo")
                                            .text_size(px(12.))
                                            .line_height(px(18.))
                                            .text_color(rgb(palette.ink))
                                            .child(view::safe_text(&raised.title)),
                                    )
                                    .child(row),
                            );
                    } else if let Some(action) = action.filter(|_| !has_editor) {
                        let tx = self.sender.clone();
                        let activate = Rc::new(move || {
                            let _ = tx.try_send(action.clone());
                        });
                        let mut button = gpui_view::action_button_with_body(
                            format!("atelier-open-{}", placed.id),
                            card,
                            sheet_label(placed, unit),
                            None,
                            activate,
                        )
                        .track_focus(focus)
                        .w_full()
                        .min_w_0()
                        .p(px(16. * scale))
                        .hover(|style| style.bg(rgb(palette.hover)));
                        let targets = self.atelier_sheets.clone();
                        button = button.on_key_down(move |event, window, cx| {
                            let stroke = &event.keystroke;
                            if stroke.modifiers != Default::default() {
                                return;
                            }
                            if let Some((_, id)) =
                                neighbors.iter().find(|(key, _)| *key == stroke.key)
                                && let Some(handle) = targets.get(id)
                            {
                                window.focus(handle, cx);
                                cx.stop_propagation();
                            }
                        });
                        paper = paper.child(button);
                    } else {
                        paper = paper.child(div().p_3().child(card));
                    }
                    if matches!(placed.sheet, Sheet::Prompt { .. }) {
                        let attachments = column()
                            .gap_1()
                            .min_w_0()
                            .children(unit.attachments.iter().take(3).map(|attachment| {
                                let kind = if attachment.is_image() {
                                    "Image"
                                } else {
                                    "File"
                                };
                                kicker(
                                    format!("{kind} · {}", view::safe_text(&attachment.name)),
                                    palette,
                                )
                            }))
                            .when(unit.attachments.len() > 3, |meta| {
                                meta.child(kicker(
                                    format!("+{} attachments", unit.attachments.len() - 3),
                                    palette,
                                ))
                            })
                            .when(unit.tools > 0, |meta| {
                                meta.child(kicker(
                                    format!(
                                        "{} {}",
                                        unit.tools,
                                        if unit.tools == 1 { "tool" } else { "tools" }
                                    ),
                                    palette,
                                ))
                            });
                        paper = paper.child(
                            column()
                                .gap_2()
                                .px(px(16. * scale))
                                .pb(px(12. * scale))
                                .children(preview.take())
                                .child(attachments),
                        );
                    }
                    if is_working {
                        #[cfg(feature = "visual-fixture")]
                        let selector = format!("atelier-working-edge-{}", placed.id);
                        paper = paper.child(
                            drawing(
                                |_, _, _| (),
                                move |bounds, (), window, _| {
                                    #[cfg(feature = "visual-fixture")]
                                    super::visual_fixture::record(&selector, bounds);
                                    window.paint_quad(gpui::quad(
                                        bounds,
                                        px(8.),
                                        gpui::transparent_black(),
                                        px(1.),
                                        rgb(palette.accent_graphic),
                                        gpui::BorderStyle::Solid,
                                    ));
                                },
                            )
                            .absolute()
                            .inset_0(),
                        );
                    }
                    let sheet = if self.appearance.animations {
                        super::motion::rise(
                            paper,
                            gpui::ElementId::Name(format!("atelier-rise-{}", placed.id).into()),
                            6.,
                        )
                    } else {
                        paper.into_any_element()
                    };
                    track = track.child(sheet);
                }
                row = row.child(track);
            }
            rows = rows.child(row);
        }
        rows
    }
}

fn working_agents<'a>(
    board: &'a atelier::Board,
    input: &atelier::Input<'_>,
    main_working: bool,
    live_children: bool,
) -> HashSet<&'a str> {
    let blocked = |id: &str| input.gates.iter().any(|gate| gate.owner == id);
    let main_working = main_working && input.session.is_some_and(|id| !blocked(id));
    board
        .groups
        .iter()
        .flat_map(|group| {
            let main_working = main_working
                && group
                    .unit
                    .as_ref()
                    .is_some_and(|unit| unit.status == Status::Running);
            group
                .lanes
                .iter()
                .filter(|(lane, _)| *lane == Lane::Agents)
                .flat_map(|(_, sheets)| sheets)
                .filter(move |placed| match &placed.sheet {
                    Sheet::Agent => main_working,
                    Sheet::Subagent(child) => {
                        live_children
                            && child.status == "running"
                            && !blocked(child.session_id.as_str())
                    }
                    _ => false,
                })
                .map(|placed| placed.id.as_str())
        })
        .collect()
}

fn status_color(status: Status, palette: ShellPalette) -> u32 {
    match status {
        Status::Running => palette.accent_graphic,
        Status::Done => palette.success_ink,
        Status::Failed => palette.danger_graphic,
        Status::Interrupted => palette.secondary_ink,
    }
}

fn sheet_label(placed: &Placed, unit: &atelier::Unit) -> String {
    match &placed.sheet {
        Sheet::Prompt { .. } => "Open prompt in Focus Sheet".into(),
        Sheet::Agent => format!(
            "Open {} in Focus Sheet",
            unit.agent.as_deref().unwrap_or("response")
        ),
        Sheet::Subagent(child) => format!("Open {} in Focus Sheet", view::safe_text(&child.title)),
        Sheet::More(count) => format!("Show {count} more in Team"),
        Sheet::Diff { .. } => "Open captured changes".into(),
        Sheet::Shells { .. } => "Open shell details in Focus Sheet".into(),
        Sheet::Gate(gate) => format!("Review {}", view::safe_text(&gate.title)),
    }
}

/// The inset header of a Board gate card: the danger dot, the request kind and its summary,
/// over a hairline divider.
fn gate_header(gate: &Gate, palette: ShellPalette) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .min_w_0()
        .px_4()
        .py_2p5()
        .border_b_1()
        .border_color(rgb(palette.divider))
        .font_family("Menlo")
        .text_size(px(12.))
        .child(
            div()
                .flex_none()
                .size(px(7.))
                .rounded_full()
                .bg(rgb(palette.danger_graphic)),
        )
        .child(
            div()
                .flex_none()
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(rgb(palette.danger_ink))
                .child(gate.kind.to_lowercase()),
        )
        .child(
            div()
                .flex_none()
                .text_color(rgb(palette.tertiary_ink))
                .child("·"),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(rgb(palette.secondary_ink))
                .child(view::safe_text(&gate.title)),
        )
}

fn kicker(label: impl Into<SharedString>, palette: ShellPalette) -> Div {
    div()
        .min_w_0()
        .truncate()
        .font_family("Menlo")
        .text_size(px(11.))
        .text_color(rgb(palette.secondary_ink))
        .child(label.into())
}

fn sheet_body(
    sheet: &Sheet,
    unit: &atelier::Unit,
    child_count: usize,
    palette: ShellPalette,
    scale: f32,
) -> Div {
    let text = |label: &str| {
        div()
            .text_size(px(13. * scale))
            .text_color(rgb(palette.secondary_ink))
            .line_height(px(19. * scale))
            .line_clamp(3)
            .text_ellipsis()
            .child(view::safe_text(label))
    };
    let code = |label: &str| {
        div()
            .min_w_0()
            .font_family("Menlo")
            .text_size(px(11. * scale))
            .truncate()
            .child(view::safe_text(label))
    };
    let status = |label: &str, ink, graphic| {
        div()
            .flex()
            .items_center()
            .gap_1p5()
            .flex_none()
            .font_family("Menlo")
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(rgb(ink))
            .text_size(px(11. * scale))
            .child(div().size(px(6.)).rounded_full().bg(rgb(graphic)))
            .child(view::safe_text(label))
    };
    let pill = |value: Status| match value {
        Status::Running => status("Running", palette.current_ink, palette.accent_graphic),
        Status::Done => status("Done", palette.success_ink, palette.success_graphic),
        Status::Interrupted => status("Interrupted", palette.warning_ink, palette.warning_graphic),
        Status::Failed => status("Failed", palette.danger_ink, palette.danger_graphic),
    };
    let heading = |label: &str, suffix: Option<String>, detail: Div| {
        column()
            .gap(px(2. * scale))
            .min_w_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        kicker(label.to_owned(), palette)
                            .flex_none()
                            .text_size(px(11. * scale)),
                    )
                    .child(detail),
            )
            .children(suffix.map(|suffix| kicker(suffix, palette).text_size(px(11. * scale))))
    };
    let delta = |added, removed| {
        div()
            .flex()
            .flex_none()
            .gap_2()
            .font_family("Menlo")
            .text_size(px(11. * scale))
            .child(
                div()
                    .text_color(rgb(palette.success_ink))
                    .child(format!("+{added}")),
            )
            .child(
                div()
                    .text_color(rgb(palette.danger_ink))
                    .child(format!("−{removed}")),
            )
    };
    let card = column().gap(px(8. * scale)).min_w_0().w_full();
    match sheet {
        Sheet::Prompt { ordinal } => card
            .child(heading(
                "PROMPT SHEET",
                ordinal.map(|n| format!("#{n}")),
                pill(unit.status),
            ))
            .when_some(unit.prompt.as_deref(), |card, prompt| {
                card.child(
                    div()
                        .font_family("Georgia")
                        .text_size(px(19. * scale))
                        .line_height(px(26. * scale))
                        .line_clamp(2)
                        .text_ellipsis()
                        .child(view::safe_text(prompt)),
                )
            })
            .when(
                unit.prompt.is_none() && unit.attachments.is_empty(),
                |card| card.child(text("Earlier prompt is outside this window")),
            ),
        Sheet::Agent => {
            let provider = unit
                .agent
                .as_deref()
                .map(|name| view::safe_text(name).to_uppercase());
            card.child(heading("YCODING AGENT", provider, pill(unit.status)))
                .when_some(unit.answer.as_deref(), |card, answer| {
                    card.child(text(answer))
                })
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .text_color(rgb(if unit.status == Status::Running {
                            palette.current_ink
                        } else {
                            palette.secondary_ink
                        }))
                        .child(code(&format!(
                            "{} {}",
                            unit.steps,
                            if unit.steps == 1 { "step" } else { "steps" }
                        )))
                        .when(child_count > 0, |meta| {
                            meta.child(code(&format!(
                                "{} {}",
                                child_count,
                                if child_count == 1 {
                                    "subagent"
                                } else {
                                    "subagents"
                                }
                            )))
                        }),
                )
        }
        Sheet::Subagent(child) => {
            let state = match child.status.as_str() {
                "running" | "starting" => status(
                    if child.status == "running" {
                        "Running"
                    } else {
                        "Starting"
                    },
                    palette.current_ink,
                    palette.accent_graphic,
                ),
                "completed" => status("Completed", palette.success_ink, palette.success_graphic),
                "failed" | "lost" => {
                    status(&child.status, palette.danger_ink, palette.danger_graphic)
                }
                _ => status(&child.status, palette.secondary_ink, palette.subtle),
            };
            card.child(heading(
                "SUBAGENT",
                child
                    .agent
                    .as_ref()
                    .map(|name| view::safe_text(name).to_uppercase()),
                state,
            ))
            .child(text(&child.title))
            .when_some(child.progress.as_deref(), |card, progress| {
                card.child(code(progress).text_color(rgb(palette.secondary_ink)))
            })
        }
        Sheet::More(count) => card.child(text(&format!("+{count} more in Team"))),
        Sheet::Diff {
            files,
            hidden,
            additions,
            deletions,
            excerpt,
        } => {
            let count = files.len() + hidden;
            card.child(heading(
                "DIFF SHEET",
                Some(format!(
                    "{count} {}",
                    if count == 1 { "FILE" } else { "FILES" }
                )),
                delta(*additions, *deletions),
            ))
            .when(!excerpt.is_empty(), |card| {
                card.child(
                    column()
                        .gap(px(2.))
                        .bg(rgb(palette.recess))
                        .rounded(px(6.))
                        .p_2()
                        .children(excerpt.iter().map(|change| {
                            let (ink, well) = match change.kind {
                                DiffKind::Added => (palette.success_ink, palette.success_tonal),
                                DiffKind::Removed => (palette.danger_ink, palette.danger_tonal),
                                _ => (palette.secondary_ink, palette.recess),
                            };
                            div()
                                .min_w_0()
                                .px_2()
                                .py(px(1.))
                                .line_clamp(4)
                                .text_ellipsis()
                                .line_height(px(18. * scale))
                                .font_family("Menlo")
                                .text_size(px(11. * scale))
                                .bg(rgb(well))
                                .text_color(rgb(ink))
                                .child(view::safe_text(&change.text))
                        })),
                )
            })
            .child(
                column()
                    .gap(px(2.))
                    .bg(rgb(palette.recess))
                    .rounded(px(6.))
                    .px_2()
                    .py_1()
                    .children(files.iter().map(|file| {
                        div()
                            .flex()
                            .justify_between()
                            .gap_2()
                            .min_w_0()
                            .child(code(&file.path))
                            .child(delta(file.additions, file.deletions))
                    }))
                    .when(*hidden > 0, |files| {
                        files.child(code(&format!("+{hidden} files")))
                    }),
            )
        }
        Sheet::Shells { shells, hidden } => card.child(kicker("TERMINAL", palette)).child(
            column()
                .gap_2()
                .bg(rgb(palette.recess))
                .rounded(px(6.))
                .px_2()
                .py_1()
                .children(shells.iter().map(|shell| {
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .min_w_0()
                        .gap_2()
                        .child(code(&shell.command))
                        .child(
                            code(&shell.status)
                                .flex_none()
                                .text_color(rgb(palette.secondary_ink)),
                        )
                }))
                .when(*hidden > 0, |shells| {
                    shells.child(code(&format!("+{hidden} calls")))
                }),
        ),
        Sheet::Gate(gate) => card
            .child(
                gate_header(gate, palette)
                    .mx(px(-16. * scale))
                    .mt(px(-16. * scale)),
            )
            .child(text(&gate.title).text_color(rgb(palette.ink)))
            .child(
                kicker("Open to review", palette)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.accent_graphic)),
            ),
    }
}

pub(super) fn dotted_desk(palette: ShellPalette) -> impl IntoElement {
    drawing(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let width = f32::from(bounds.size.width).max(0.) as usize;
            let height = f32::from(bounds.size.height).max(0.) as usize;
            for x in (12..width).step_by(24) {
                for y in (12..height).step_by(24) {
                    window.paint_quad(gpui::fill(
                        Bounds::new(
                            bounds.origin + point(px(x as f32), px(y as f32)),
                            size(px(1.), px(1.)),
                        ),
                        rgb(palette.dot),
                    ));
                }
            }
        },
    )
    .absolute()
    .inset_0()
}

const DASH: f32 = 6.;
const GAP: f32 = 5.;
const ARROW_LENGTH: f32 = 10.;
const ARROW_HALF_WIDTH: f32 = 5.5;
const MARCH_PERIODS: f32 = 5.;
const RESTING_BREATH: f32 = 0.6;
const BOW: f32 = 22.;
const CURVE_STEPS: usize = 64;
const TAPER_START: f32 = 3.2;
const TAPER_END: f32 = 1.4;
const COMET_DOTS: usize = 9;

fn bezier(
    start: gpui::Point<Pixels>,
    end: gpui::Point<Pixels>,
    a: gpui::Point<Pixels>,
    b: gpui::Point<Pixels>,
) -> Vec<(f32, f32)> {
    let [s, e, a, b] = [start, end, a, b].map(|p| (f32::from(p.x), f32::from(p.y)));
    (0..=48)
        .map(|step| {
            let t = step as f32 / 48.;
            let u = 1. - t;
            let blend = |s: f32, a: f32, b: f32, e: f32| {
                u * u * u * s + 3. * u * u * t * a + 3. * u * t * t * b + t * t * t * e
            };
            (blend(s.0, a.0, b.0, e.0), blend(s.1, a.1, b.1, e.1))
        })
        .collect()
}

fn trace(points: &[(f32, f32)], from: f32, to: f32) -> Vec<(f32, f32)> {
    let mut walked = 0.;
    let mut out = Vec::new();
    for pair in points.windows(2) {
        let (p, q) = (pair[0], pair[1]);
        let length = ((q.0 - p.0).powi(2) + (q.1 - p.1).powi(2)).sqrt();
        let (lo, hi) = (walked, walked + length);
        walked = hi;
        if hi <= from || lo >= to || length == 0. {
            continue;
        }
        let at = |distance: f32| {
            let t = ((distance - lo) / length).clamp(0., 1.);
            (p.0 + (q.0 - p.0) * t, p.1 + (q.1 - p.1) * t)
        };
        let (enter, leave) = (at(from.max(lo)), at(to.min(hi)));
        if out.last() != Some(&enter) {
            out.push(enter);
        }
        out.push(leave);
    }
    out
}

fn length(points: &[(f32, f32)]) -> f32 {
    points
        .windows(2)
        .map(|pair| ((pair[1].0 - pair[0].0).powi(2) + (pair[1].1 - pair[0].1).powi(2)).sqrt())
        .sum()
}

#[derive(Clone, Copy)]
struct Motion {
    progress: f32,
    phase: f32,
    breath: f32,
    cycle: Option<f32>,
}

const CALM: Motion = Motion {
    progress: 1.,
    phase: 0.,
    breath: RESTING_BREATH,
    cycle: None,
};

fn key_hash(key: &str) -> u32 {
    key.bytes().fold(0x811c_9dc5_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    })
}

fn unit(hash: u32, shift: u32) -> f32 {
    ((hash >> shift) & 0xff) as f32 / 255.
}

fn pending_curve(key: &str, gate: &Bounds<Pixels>, raiser: &Bounds<Pixels>) -> Vec<(f32, f32)> {
    let value = |pixels: Pixels| f32::from(pixels);
    let hash = key_hash(key);
    let (x0, y0) = (value(raiser.right()), value(raiser.top()) + 22.);
    let (x3, y3) = (value(gate.left()), value(gate.top()) + 22.);
    let reach = (x3 - x0).max(48.);
    let (x1, x2) = (
        x0 + reach * (0.3 + 0.2 * unit(hash, 0)),
        x3 - reach * (0.3 + 0.2 * unit(hash, 8)),
    );
    let bow = (unit(hash, 16) * 2. - 1.) * BOW;
    (0..=CURVE_STEPS)
        .map(|step| {
            let t = step as f32 / CURVE_STEPS as f32;
            let u = 1. - t;
            let blend = |a: f32, b: f32, c: f32, d: f32| {
                u * u * u * a + 3. * u * u * t * b + 3. * u * t * t * c + t * t * t * d
            };
            (
                blend(x0, x1, x2, x3),
                blend(y0, y0, y3, y3) + bow * (std::f32::consts::PI * t).sin().powi(2),
            )
        })
        .collect()
}

fn point_at(points: &[(f32, f32)], distance: f32) -> (f32, f32) {
    let mut walked = 0.;
    for pair in points.windows(2) {
        let reach = length(pair);
        if walked + reach >= distance && reach > 0. {
            let t = (distance - walked) / reach;
            return (
                pair[0].0 + (pair[1].0 - pair[0].0) * t,
                pair[0].1 + (pair[1].1 - pair[0].1) * t,
            );
        }
        walked += reach;
    }
    points[points.len() - 1]
}

fn ribbon(points: &[(f32, f32)], start: f32, total: f32, widths: (f32, f32)) -> Vec<(f32, f32)> {
    if points.len() < 2 {
        return Vec::new();
    }
    let mut walked = start;
    let sides = points
        .iter()
        .enumerate()
        .map(|(index, point)| {
            if index > 0 {
                walked += length(&points[index - 1..=index]);
            }
            let (before, after) = (
                points[index.saturating_sub(1)],
                points[(index + 1).min(points.len() - 1)],
            );
            let (dx, dy) = (after.0 - before.0, after.1 - before.1);
            let reach = dx.hypot(dy).max(f32::EPSILON);
            let half =
                (widths.0 + (widths.1 - widths.0) * (walked / total.max(1.)).clamp(0., 1.)) / 2.;
            let (nx, ny) = (-dy / reach * half, dx / reach * half);
            ((point.0 + nx, point.1 + ny), (point.0 - nx, point.1 - ny))
        })
        .collect::<Vec<_>>();
    let cap = |center: (f32, f32), left: (f32, f32), right: (f32, f32), outward: f32| {
        let (rx, ry) = ((left.0 - right.0) / 2., (left.1 - right.1) / 2.);
        (1..4)
            .map(|step| {
                let angle = std::f32::consts::PI * step as f32 / 4.;
                (
                    center.0 + rx * angle.cos() + outward * ry * angle.sin(),
                    center.1 + ry * angle.cos() - outward * rx * angle.sin(),
                )
            })
            .collect::<Vec<_>>()
    };
    let last = sides.len() - 1;
    let mut polygon = sides.iter().map(|side| side.0).collect::<Vec<_>>();
    polygon.extend(cap(points[last], sides[last].0, sides[last].1, 1.));
    polygon.extend(sides.iter().rev().map(|side| side.1));
    polygon.extend(cap(points[0], sides[0].1, sides[0].0, 1.));
    polygon
}

fn stroke_line(window: &mut Window, points: &[(f32, f32)], width: f32, color: gpui::Hsla) {
    let Some((first, rest)) = points.split_first() else {
        return;
    };
    let mut path = gpui::PathBuilder::stroke(px(width));
    path.move_to(point(px(first.0), px(first.1)));
    for (x, y) in rest {
        path.line_to(point(px(*x), px(*y)));
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn disc(window: &mut Window, center: (f32, f32), radius: f32, color: gpui::Hsla) {
    window.paint_quad(gpui::quad(
        Bounds::new(
            point(px(center.0 - radius), px(center.1 - radius)),
            size(px(radius * 2.), px(radius * 2.)),
        ),
        px(radius),
        color,
        px(0.),
        gpui::transparent_black(),
        gpui::BorderStyle::Solid,
    ));
}

fn paint_pending(
    window: &mut Window,
    key: &str,
    curve: &[(f32, f32)],
    palette: ShellPalette,
    motion: Motion,
) {
    let Motion {
        progress,
        phase,
        breath,
        cycle,
    } = motion;
    if progress <= 0. {
        return;
    }
    let color = palette.danger_graphic;
    let total = length(curve);
    let visible = total * progress;
    let partial;
    let shown = if progress < 1. {
        partial = trace(curve, 0., visible);
        &partial[..]
    } else {
        curve
    };
    for (width, base, swing) in [(11., 0.07, 0.1), (5., 0.12, 0.16)] {
        stroke_line(
            window,
            shown,
            width,
            super::shell::alpha(color, base + swing * breath),
        );
    }
    let mut dashes = gpui::PathBuilder::fill();
    for (from, to) in dash_spans(visible, phase)
        .into_iter()
        .filter(|(from, to)| to > from)
    {
        let segment = trace(curve, from, to);
        let polygon = ribbon(&segment, from, total, (TAPER_START, TAPER_END));
        let Some((first, rest)) = polygon.split_first() else {
            continue;
        };
        dashes.move_to(point(px(first.0), px(first.1)));
        for (x, y) in rest {
            dashes.line_to(point(px(*x), px(*y)));
        }
        dashes.close();
    }
    if let Ok(path) = dashes.build() {
        window.paint_path(path, rgb(color));
    }
    if let Some(cycle) = cycle {
        let head = ((cycle + unit(key_hash(key), 24)).fract()) * total;
        for step in 0..COMET_DOTS {
            let behind = step as f32 * 5.;
            if head < behind || head - behind > visible {
                continue;
            }
            let at = point_at(curve, head - behind);
            let fade = 1. - step as f32 / COMET_DOTS as f32;
            disc(
                window,
                at,
                1.4 + 2.2 * fade,
                super::shell::alpha(palette.danger_ink, 0.8 * fade),
            );
            if step == 0 {
                disc(window, at, 8., super::shell::alpha(color, 0.24));
            }
        }
    }
    let origin = (curve[0].0 + 5., curve[0].1);
    disc(
        window,
        origin,
        7. + 5. * breath,
        super::shell::alpha(color, 0.14 + 0.22 * breath),
    );
    window.paint_quad(gpui::quad(
        Bounds::new(
            point(px(origin.0 - 4.), px(origin.1 - 4.)),
            size(px(8.), px(8.)),
        ),
        px(4.),
        rgb(palette.sheet),
        px(1.5),
        rgb(color),
        gpui::BorderStyle::Solid,
    ));
    if progress < 1. {
        return;
    }
    let tip = curve[curve.len() - 1];
    disc(
        window,
        tip,
        9. + 6. * breath,
        super::shell::alpha(color, 0.12 + 0.2 * breath),
    );
    let [tip, left, right] = arrowhead(curve);
    let mut head = gpui::PathBuilder::fill();
    head.move_to(point(px(tip.0), px(tip.1)));
    head.line_to(point(px(left.0), px(left.1)));
    head.line_to(point(px(right.0), px(right.1)));
    head.close();
    if let Ok(head) = head.build() {
        window.paint_path(head, rgb(color));
    }
}

struct Wire {
    link: atelier::Link,
    working: bool,
}

impl Wire {
    fn new(link: &atelier::Link, working: &HashSet<&str>) -> Self {
        Self {
            link: link.clone(),
            working: link.tone == atelier::Tone::Structure && working.contains(link.to.as_str()),
        }
    }
}

fn working_trace(curve: &[(f32, f32)], phase: f32) -> Vec<(f32, f32)> {
    let total = length(curve);
    let head = phase * (total + 18.);
    trace(curve, (head - 18.).max(0.), head.min(total))
}

fn wires(
    geometry: Geometry,
    wires: Rc<[Wire]>,
    palette: ShellPalette,
    motion: Motion,
) -> gpui::Canvas<()> {
    drawing(
        |_, _, _| (),
        move |_, (), window, _| {
            #[cfg(feature = "visual-fixture")]
            super::visual_fixture::record_paint("wires");
            if motion.progress <= 0. {
                return;
            }
            let geometry = geometry.borrow();
            for Wire { link, working } in wires.iter() {
                let Some((from, to)) = geometry.get(&link.from).zip(geometry.get(&link.to)) else {
                    continue;
                };
                if link.tone == atelier::Tone::Pending {
                    let curve = pending_curve(&link.from, from, to);
                    #[cfg(feature = "visual-fixture")]
                    super::visual_fixture::record_wire(
                        &format!("{}>{}", link.from, link.to),
                        &curve,
                    );
                    paint_pending(window, &link.from, &curve, palette, motion);
                    continue;
                }
                let (start, end, a, b) = if from.left() >= to.left() {
                    let bend = from.right().max(to.right()) + px(18.);
                    let start = point(from.right(), from.top() + px(40.));
                    let end = point(to.right(), to.top() + px(40.));
                    (start, end, point(bend, start.y), point(bend, end.y))
                } else {
                    let start = point(from.right(), from.top() + px(40.));
                    let end = point(to.left(), to.top() + px(40.));
                    let bend = (start.x + end.x) / 2.;
                    (start, end, point(bend, start.y), point(bend, end.y))
                };
                let curve = bezier(start, end, a, b);
                let color = match link.tone {
                    atelier::Tone::Structure => palette.accent_graphic,
                    atelier::Tone::Pending => palette.danger_graphic,
                    atelier::Tone::Settled => palette.success_graphic,
                };
                let partial;
                let shown = if motion.progress < 1. {
                    partial = trace(&curve, 0., length(&curve) * motion.progress);
                    &partial[..]
                } else {
                    &curve
                };
                stroke_line(window, shown, 1.8, rgb(color).into());
                if *working && let Some(cycle) = motion.cycle {
                    let phase = (cycle + unit(key_hash(&link.to), 24)).fract();
                    let highlight = working_trace(&curve, phase);
                    stroke_line(window, &highlight, 6., super::shell::alpha(color, 0.28));
                    stroke_line(window, &highlight, 3., rgb(color).into());
                    #[cfg(feature = "visual-fixture")]
                    super::visual_fixture::record_wire(
                        &format!("working:{}>{}", link.from, link.to),
                        &highlight,
                    );
                }
                for endpoint in std::iter::once(start).chain((motion.progress >= 1.).then_some(end))
                {
                    window.paint_quad(gpui::quad(
                        Bounds::new(endpoint - point(px(4.), px(4.)), size(px(8.), px(8.))),
                        px(4.),
                        rgb(palette.sheet),
                        px(1.5),
                        rgb(color),
                        gpui::BorderStyle::Solid,
                    ));
                }
            }
        },
    )
    .absolute()
    .inset_0()
}

/// The chronology of the Board: an elbow in the left gutter from each prompt sheet to the
/// next one, drawn in a quiet solid line with a node at both ends so it never reads as a
/// dependency wire.
fn chronology(
    geometry: Geometry,
    sequence: Vec<(String, String)>,
    palette: ShellPalette,
) -> gpui::Canvas<()> {
    drawing(
        |_, _, _| (),
        move |_, (), window, _| {
            let geometry = geometry.borrow();
            for (from, to) in &sequence {
                let Some((a, b)) = geometry.get(from).zip(geometry.get(to)) else {
                    continue;
                };
                let rail = f32::from(a.left().min(b.left())) - 14.;
                let (y0, y1) = (f32::from(a.top()) + 22., f32::from(b.top()) + 22.);
                let points = [
                    (f32::from(a.left()), y0),
                    (rail, y0),
                    (rail, y1),
                    (f32::from(b.left()), y1),
                ];
                #[cfg(feature = "visual-fixture")]
                super::visual_fixture::record_wire(&format!("sequence:{from}>{to}"), &points);
                let color: gpui::Hsla = rgb(palette.subtle).into();
                stroke_line(window, &points, 1.5, color);
                disc(window, points[0], 3., color);
                disc(window, points[3], 3.5, rgb(palette.accent_graphic).into());
            }
        },
    )
    .absolute()
    .inset_0()
}

fn dash_spans(visible: f32, phase: f32) -> Vec<(f32, f32)> {
    let period = DASH + GAP;
    let mut cursor = phase.rem_euclid(period) - period;
    let mut spans = Vec::new();
    while cursor < visible {
        spans.push((cursor.max(0.), (cursor + DASH).min(visible)));
        cursor += period;
    }
    spans
}

fn arrowhead(curve: &[(f32, f32)]) -> [(f32, f32); 3] {
    let tip = curve[curve.len() - 1];
    let back = curve
        .iter()
        .rev()
        .find(|point| {
            ((tip.0 - point.0).powi(2) + (tip.1 - point.1).powi(2)).sqrt() >= ARROW_LENGTH
        })
        .copied()
        .unwrap_or(curve[0]);
    let reach = ((tip.0 - back.0).powi(2) + (tip.1 - back.1).powi(2))
        .sqrt()
        .max(f32::EPSILON);
    let (dx, dy) = ((tip.0 - back.0) / reach, (tip.1 - back.1) / reach);
    let base = (tip.0 - dx * ARROW_LENGTH, tip.1 - dy * ARROW_LENGTH);
    [
        tip,
        (
            base.0 - dy * ARROW_HALF_WIDTH,
            base.1 + dx * ARROW_HALF_WIDTH,
        ),
        (
            base.0 + dy * ARROW_HALF_WIDTH,
            base.1 - dx * ARROW_HALF_WIDTH,
        ),
    ]
}

fn pulses(wires: &[Wire], animate: bool) -> bool {
    animate
        && wires
            .iter()
            .any(|wire| wire.working || wire.link.tone == atelier::Tone::Pending)
}

fn flowing_wires(
    geometry: Geometry,
    links: Rc<[Wire]>,
    palette: ShellPalette,
    animate: bool,
) -> AnyElement {
    if !animate || links.is_empty() {
        return wires(geometry, links, palette, CALM).into_any_element();
    }
    if !pulses(&links, animate) {
        let id = links
            .iter()
            .map(|wire| format!("{}>{}", wire.link.from, wire.link.to))
            .collect::<Vec<_>>()
            .join(",");
        let frame = move |progress| {
            wires(
                geometry.clone(),
                links.clone(),
                palette,
                Motion { progress, ..CALM },
            )
        };
        return super::motion::draw_in(
            frame(0.),
            gpui::ElementId::Name(format!("atelier-wires-{id}").into()),
            frame,
        );
    }
    super::motion::pulse(
        wires(geometry.clone(), links.clone(), palette, CALM),
        gpui::ElementId::Name("atelier-board-wires".into()),
        move |delta| {
            wires(
                geometry.clone(),
                links.clone(),
                palette,
                Motion {
                    progress: 1.,
                    phase: delta * MARCH_PERIODS * (DASH + GAP),
                    breath: super::motion::breath(delta),
                    cycle: Some(delta),
                },
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_wires_keep_their_loop_only_when_motion_is_allowed() {
        let wire = |tone| {
            Wire::new(
                &atelier::Link {
                    from: "gate:a".into(),
                    to: "agent:u".into(),
                    tone,
                },
                &HashSet::new(),
            )
        };
        let pending = [wire(atelier::Tone::Structure), wire(atelier::Tone::Pending)];
        let settled = [wire(atelier::Tone::Structure), wire(atelier::Tone::Settled)];
        assert!(pulses(&pending, true));
        assert!(!pulses(&pending, false));
        assert!(!pulses(&settled, true));
        assert!(!pulses(&[], true));
    }

    #[test]
    fn board_wires_loop_for_reported_work_without_a_pending_gate() {
        let units = atelier::units(
            &[ui::Message {
                id: "prompt".into(),
                created: 1,
                streaming: false,
                author: "You".into(),
                text: "Check the layout".into(),
                from_user: true,
                delivery: ui::DeliveryStatus::Read,
                parts: Vec::new(),
            }],
            true,
        );
        let children = [
            ("child", "running"),
            ("starting", "starting"),
            ("waiting", "waiting"),
            ("completed", "completed"),
        ]
        .map(|(id, status)| ui::TeamChild {
            session_id: id.into(),
            status: status.into(),
            created: Some(2),
            ..Default::default()
        });
        let mut input = atelier::Input {
            session: Some("root"),
            units: &units,
            children: &children,
            origins: None,
            gates: Vec::new(),
            older_history: false,
            picked: None,
        };
        let board = atelier::board(&input);
        let links = &board.groups[0].links;
        let working = working_agents(&board, &input, true, true);
        let wires = links
            .iter()
            .map(|link| Wire::new(link, &working))
            .collect::<Vec<_>>();
        assert!(
            pulses(&wires, true),
            "working agents need moving links without a gate"
        );
        assert!(!pulses(&wires, false));
        assert_eq!(working, HashSet::from(["agent:prompt", "subagent:child"]));
        assert_eq!(
            wires
                .iter()
                .filter(|wire| wire.working)
                .map(|wire| (wire.link.from.as_str(), wire.link.to.as_str()))
                .collect::<Vec<_>>(),
            [
                ("prompt:prompt", "agent:prompt"),
                ("agent:prompt", "subagent:child")
            ],
        );
        assert_eq!(
            working_agents(&board, &input, false, true),
            HashSet::from(["subagent:child"])
        );
        assert_eq!(
            working_agents(&board, &input, true, false),
            HashSet::from(["agent:prompt"])
        );
        let inactive = working_agents(&board, &input, false, false);
        assert!(!pulses(
            &links
                .iter()
                .map(|link| Wire::new(link, &inactive))
                .collect::<Vec<_>>(),
            true
        ));

        input.gates.push(Gate {
            key: "pending".into(),
            kind: "Permission",
            title: "Review a request".into(),
            owner: "child".into(),
        });
        let gated = atelier::board(&input);
        assert_eq!(
            working_agents(&gated, &input, true, true),
            HashSet::from(["agent:prompt"])
        );
        input.gates[0].owner = "root".into();
        let gated = atelier::board(&input);
        assert_eq!(
            working_agents(&gated, &input, true, true),
            HashSet::from(["subagent:child"])
        );
    }

    #[test]
    fn the_working_highlight_moves_toward_the_destination_without_changing_the_curve() {
        let curve = [(0., 0.), (100., 0.)];
        for (phase, expected) in [(0.25, [11.5, 29.5]), (0.75, [70.5, 88.5])] {
            let highlight = working_trace(&curve, phase);
            assert_eq!(highlight.len(), 2);
            for ((x, y), expected_x) in highlight.into_iter().zip(expected) {
                assert!((x - expected_x).abs() < 0.001);
                assert_eq!(y, 0.);
            }
        }
    }

    fn bounds(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[test]
    fn dashes_march_from_the_raiser_toward_the_gate() {
        let first_dash = |phase| {
            dash_spans(200., phase)
                .into_iter()
                .find(|(from, to)| *from >= 0. && to - from == DASH)
                .expect("a whole dash")
                .0
        };
        assert!((first_dash(2.) - first_dash(0.) - 2.).abs() < 1e-4);
        assert!((first_dash(4.) - first_dash(2.) - 2.).abs() < 1e-4);
        let period = DASH + GAP;
        assert_eq!(
            dash_spans(200., 0.),
            dash_spans(200., period * MARCH_PERIODS)
        );
        assert!(
            dash_spans(200., 3.)
                .iter()
                .all(|(from, to)| *from >= 0. && to - from <= DASH + 1e-4)
        );
    }

    #[test]
    fn a_pending_curve_is_a_deterministic_fan_stroke_between_the_raiser_and_the_gate() {
        let raiser = bounds(300., 200., 200., 120.);
        let gate = bounds(800., 300., 300., 100.);
        let curve = pending_curve("gate:a", &gate, &raiser);
        assert_eq!(curve, pending_curve("gate:a", &gate, &raiser));
        assert_ne!(curve, pending_curve("gate:b", &gate, &raiser));
        assert_eq!(curve[0], (500., 222.));
        assert_eq!(curve[curve.len() - 1], (800., 322.));
        assert_eq!(
            pending_curve("gate:a", &bounds(800., 500., 300., 100.), &raiser)[0],
            curve[0]
        );
        assert!(curve.windows(2).all(|pair| pair[1].0 > pair[0].0));
        assert!(
            curve
                .iter()
                .all(|(_, y)| *y >= 222. - BOW && *y <= 322. + BOW)
        );
        let (first, second) = (curve[0], curve[1]);
        assert!((second.1 - first.1).abs() < (second.0 - first.0).abs() * 0.1);
        let (before, last) = (curve[curve.len() - 2], curve[curve.len() - 1]);
        assert!((last.1 - before.1).abs() < (last.0 - before.0).abs() * 0.1);
    }

    #[test]
    fn the_ribbon_tapers_from_the_raiser_to_the_arrowhead() {
        let line = [(0., 0.), (50., 0.), (100., 0.), (150., 0.), (200., 0.)];
        let polygon = ribbon(&line, 0., 200., (4., 1.));
        let widest_near = polygon
            .iter()
            .filter(|(x, _)| *x <= 10.)
            .map(|(_, y)| y.abs())
            .fold(0., f32::max);
        let widest_far = polygon
            .iter()
            .filter(|(x, _)| (190. ..=200.).contains(x))
            .map(|(_, y)| y.abs())
            .fold(0., f32::max);
        assert!(widest_near > widest_far);
        assert!((widest_near - 2.).abs() < 0.3);
    }

    #[test]
    fn the_arrowhead_tip_sits_on_the_last_point_and_points_along_the_curve() {
        let curve = [(0., 0.), (60., 0.), (100., 40.), (140., 40.)];
        let [tip, left, right] = arrowhead(&curve);
        assert_eq!(tip, (140., 40.));
        assert!(left.0 < tip.0 && right.0 < tip.0);
        assert!((left.1 - 40. + (right.1 - 40.)).abs() < 1e-4);
        assert!((left.1 - right.1).abs() > ARROW_HALF_WIDTH);
    }

    #[test]
    fn breathing_is_a_slow_loop_that_rests_at_both_ends_of_the_period() {
        assert_eq!(super::super::motion::breath(0.), 0.);
        assert!((super::super::motion::breath(0.5) - 1.).abs() < 1e-6);
        assert!(super::super::motion::breath(1.).abs() < 1e-6);
    }
}
