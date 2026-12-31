use std::{cell::Cell, collections::HashSet};
use ycoding_client::transcript::Place;

use gpui::{Bounds, Pixels, SharedString, Stateful, canvas as drawing, point};

use super::*;
use crate::{
    atelier::{self, Canvas, DiffKind, Direction, Gate, Lane, Placed, Sheet, Status, View},
    presentation::{ShellPalette, tokens},
};

pub(super) mod board;
pub(crate) mod empty;
pub(super) mod nav;
pub(super) mod timeline;

type Geometry = Rc<RefCell<HashMap<String, Bounds<Pixels>>>>;
type BoardPulse = Rc<Cell<f32>>;

impl Desktop {
    pub(super) fn atelier_workspace(&self) -> bool {
        self.state.page == Page::Chat
            && self.state.dot_thread.is_none()
            && (self.state.chat.session.is_some() || !self.state.chat.outbox.is_empty())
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
        gpui_view::intelligent::store(&self.transcript_ui)
            .enter(state.chat.selected_session.as_deref().unwrap_or("session"));
        gpui_view::intelligent::sync_scenarios(&self.transcript_ui, state, &submit);
        gpui_view::intelligent::sync_meshes(&self.transcript_ui, state, &submit);
        gpui_view::intelligent::BlockView::clear_focus_stage_reveal(window, cx);
        let frames = self.shown_frames(window);
        let viewport = f32::from(window.viewport_size().width) - self.meeting_width(window);
        let companion = frames[1]
            .filter(|frame| {
                frame.dock.is_some() && !frame.overlay && self.atelier_view != View::Focus
            })
            .map_or(0., |frame| frame.rect.width);
        let width = crate::workbench::center_width(viewport, &frames);
        let layout = self.reading.layout(
            viewport - companion,
            width,
            self.atelier_view,
            state.project_panel,
        );
        let confirmed = view::displayable(&state.chat.transcript, &state.connection);
        if !self.screen_index.guiding() {
            self.transcript_ui.sync_previews(
                state,
                self.atelier_view,
                self.application.as_ref(),
                cx,
            );
        }
        let units = atelier::units(
            confirmed.map_or(&[], Vec::as_slice),
            state.chat.session.as_ref().is_some_and(|row| row.running),
        );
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
            .filter(|_| self.decision_dock_open())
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
                && (history.page.before.is_some() || history.page.gap.is_some())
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
            older_history: older.is_some_and(|history| history.page.before.is_some()),
            picked: None,
            live: self.live_sheet(),
        };
        let old_button = older.map(|history| {
            let enabled = state.connection.revision() == Some(history.revision)
                && state.connection.generation == history.generation
                && !history.loading;
            let label = if history.loading {
                "Reading history…"
            } else {
                "Older history"
            };
            let page = &history.page;
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .children(page.before.as_ref().map(|cursor| {
                    if enabled {
                        self.button(
                            "atelier-older",
                            label,
                            None,
                            Action::Intent(history.read(Place::Before(cursor.clone()))),
                        )
                    } else {
                        gpui_view::disabled_button("atelier-older".into(), label, label.into())
                    }
                }))
                .when(enabled && page.paged && page.before.is_some(), |row| {
                    row.child(self.button(
                        "atelier-first",
                        "First messages",
                        None,
                        Action::Intent(history.read(Place::Oldest)),
                    ))
                })
                .children(gpui_view::history_gap(state, &submit))
        });
        let measured = self.atelier_floating.clone();
        let floating = measured.get();
        let live = (state.chat.session.as_ref().is_some_and(|row| row.running)
            && gate_keys.is_empty())
        .then(|| self.live_row(confirmed.map_or(&[], Vec::as_slice), units.last(), palette));
        let composer_width = (width * 0.91).min(850.);
        let floating_board = self.atelier_view == View::Canvas;
        let focus = self.atelier_view == View::Focus;
        let window_height = f32::from(window.viewport_size().height);
        let short = window_height <= 830.;
        let compact = window_height <= 725.;
        let footer =
            move |composer: AnyElement, spool: Option<AnyElement>, live: Option<AnyElement>| {
                let measured = measured.clone();
                div()
                    .flex_none()
                    .relative()
                    .w_full()
                    .when(floating_board, |footer| {
                        footer.absolute().left_0().right_0().bottom_0().child(
                            drawing(
                                move |bounds, _, _| measured.set(f32::from(bounds.size.height)),
                                |_, (), _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        )
                    })
                    .child(
                        column()
                            .relative()
                            .w_full()
                            .pt(px(if short { 3. } else { 8. }))
                            .pb(px(if short { 10. } else { 16. }))
                            .child(
                                column()
                                    .w_full()
                                    .max_w(px(composer_width))
                                    .mx_auto()
                                    .gap_2()
                                    .children(spool)
                                    .children(live)
                                    .child(composer),
                            ),
                    )
            };
        let has_pending_inputs = state.chat.session.is_some()
            && match &state.chat.pending_inputs {
                Read::Unavailable => false,
                Read::Loading | Read::Failed(_) => true,
                Read::Ready(_) => {
                    view::displayable_at(&state.chat.pending_inputs, &state.connection)
                        .is_some_and(|(items, _)| !items.is_empty())
                }
            };
        let pending = state
            .chat
            .pending_prompts(confirmed.map_or(&[], Vec::as_slice));
        let has_history = !units.is_empty() || pending.clone().next().is_some();
        if !has_history
            && !has_pending_inputs
            && gate_keys.is_empty()
            && old_button.is_none()
            && live.is_none()
            && state.chat.outbox.is_empty()
            && !state.project_panel
            && state.chat.transcript_refresh_error.is_none()
            && matches!(&state.chat.transcript, Read::Ready(data) if revision == Some(data.revision) && data.value.is_empty())
            && let Some(session) = state.chat.session.as_ref()
            && state.chat.selected_session.as_ref() == Some(&session.id)
        {
            let overview =
                self.empty_workspace_body(state, palette, width, &view::safe_text(&session.title));
            let id = empty::empty_view_id(self.atelier_view);
            return column()
                .id(id)
                .scene_probe(id)
                .relative()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .child(
                    div()
                        .id("session-overview-scroll")
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(overview),
                )
                .child(footer(composer, None, None))
                .into_any_element();
        }
        let has_sending =
            self.atelier_view != View::Focus && has_history && !state.chat.outbox.is_empty();
        let spool = if has_sending {
            Some(
                column()
                    .gap_1()
                    .when(has_pending_inputs, |column| {
                        column.child(
                            gpui_view::pending_inputs(
                                state,
                                palette,
                                submit.clone(),
                                &self.transcript_ui,
                            )
                            .into_any_element(),
                        )
                    })
                    .child(
                        column()
                            .id("atelier-sending")
                            .max_h(px(96.))
                            .overflow_y_scroll()
                            .children(pending.map(|item| {
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .gap_2()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .rounded(px(10.))
                                            .px_3()
                                            .py_1()
                                            .bg(rgb(palette.current))
                                            .child(view::safe_text(&item.text)),
                                    )
                                    .child(gpui_view::delivery_status_view(
                                        &item.id,
                                        item.status,
                                        palette,
                                        gpui_view::frame_motion(),
                                    ))
                            })),
                    )
                    .into_any_element(),
            )
        } else if has_pending_inputs {
            Some(
                gpui_view::pending_inputs(state, palette, submit.clone(), &self.transcript_ui)
                    .into_any_element(),
            )
        } else {
            None
        };
        let line = (self.atelier_view == View::Timeline && has_history).then(|| {
            let groups = atelier::board(&input).groups;
            gpui_view::intelligent::prepare_answers(
                &self.transcript_ui,
                groups.iter().filter_map(|group| group.unit.as_ref()),
            );
            let line = crate::timeline::history(&groups);
            if self.evidence.reveal
                && let Some(key) = &self.evidence.selected
                && let Some(row) = line.rows.iter().find(|row| &row.key == key)
            {
                self.reading.reveal(row);
                self.evidence.reveal = false;
            }
            let line = self.reading.filtered(line);
            self.track_timeline_attempts(&line, cx);
            line
        });
        let selected = line.as_ref().and_then(|line| self.reading.selected(line));
        let changes = if state.project_panel {
            Some(self.reading_project(state, palette))
        } else {
            (layout.right > 0. && self.atelier_view != View::Focus)
                .then(|| self.reading_changes(state, palette, &units, selected))
        };
        let changes = changes.map(|panel| panel.track_focus(&self.reading_focus));
        let wrap = |desk: AnyElement| layout.render(desk, changes);
        let use_canvas = self.atelier_view == View::Canvas && has_history;
        let timeline_inset =
            if self.atelier_view == View::Timeline && layout.right > 0. && !state.project_panel {
                layout.right
            } else {
                0.
            };
        let evidence_width = (width - timeline_inset).max(1.);
        let track = composer_width;
        let mut desk = column()
            .relative()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .gap(px(if focus && compact { 0. } else { 8. }))
            .when(timeline_inset > 0., |desk| desk.pr(px(timeline_inset)));
        let animate = gpui_view::frame_motion();
        let (from, to, transition) = self.tab_slide;
        let travel = match to.cmp(&from) {
            std::cmp::Ordering::Greater => motion::VIEW_TRAVEL,
            std::cmp::Ordering::Less => -motion::VIEW_TRAVEL,
            std::cmp::Ordering::Equal => 0.,
        };
        let reveal = |surface: Stateful<Div>| {
            if units.is_empty() {
                return surface.into_any_element();
            }
            let session = state.chat.selected_session.as_deref().unwrap_or_default();
            motion::view_in(
                surface,
                gpui::ElementId::NamedInteger(
                    format!("reading-{session}").into(),
                    transition as u64,
                ),
                (travel, 0.),
                units.iter().any(|unit| !unit.blocks.is_empty()),
            )
        };
        if use_canvas {
            let width = layout.center;
            let columns = atelier::columns(width);
            let width = width.max(1.);
            let wide = columns.wired();
            let gutter = if wide { 32. } else { 16. };
            let scale = if wide {
                f32::from(self.atelier_zoom) / 100.
            } else {
                1.
            };
            let height = f32::from(window.viewport_size().height);
            let mut board = atelier::board(&input);
            let total = board.groups.len();
            self.board.prune_selection(&units);
            self.board.filter.apply(&mut board);
            let focused = self
                .atelier_sheets
                .iter()
                .find(|(_, handle)| handle.is_focused(window))
                .map(|(id, _)| id.clone());
            board::show_attempts(
                &mut board,
                self.board.filter,
                focused.as_deref().or(self.evidence.selected.as_deref()),
            );
            let main_working = revision.is_some()
                && state.chat.session.as_ref().is_some_and(|row| {
                    row.status_known
                        && row.running
                        && !row.waiting
                        && input.session == Some(row.id.as_str())
                });
            let working = working_agents(&board, &input, main_working, live_children);
            let pulse = (wide && animate && !working.is_empty()).then(|| Rc::new(Cell::new(0.)));
            let jump = self.atelier_gate_jump(&gate_keys, palette);
            let dock = if self.decision_dock_open() {
                self.decision_dock(palette, window, cx)
                    .map(IntoElement::into_any_element)
            } else {
                None
            };
            let gate_key = newest.as_ref().map(|(key, _)| key);
            let geometry: Geometry = Default::default();
            let mut sheets = HashSet::new();
            for placed in board
                .groups
                .iter()
                .flat_map(|group| group.lanes.iter().flat_map(|(_, entries)| entries))
            {
                sheets.insert(placed.id.clone());
                if let Sheet::Shells { shells, .. } = &placed.sheet {
                    sheets.extend(shells.iter().map(atelier::Shell::key));
                }
            }
            self.reveals.settle_scope(
                state.chat.selected_session.as_deref().unwrap_or_default(),
                sheets.iter().map(String::as_str),
            );
            self.atelier_sheets.retain(|id, _| sheets.contains(id));
            for id in sheets {
                self.atelier_sheets
                    .entry(id)
                    .or_insert_with(|| cx.focus_handle().tab_stop(true));
            }
            let hovered = self.board.hover.borrow().clone();
            let active = hovered
                .as_deref()
                .filter(|_| !window.last_input_was_keyboard())
                .or(focused.as_deref())
                .or(self.board.inspected.as_deref())
                .or(self.evidence.selected.as_deref())
                .and_then(|id| {
                    board
                        .groups
                        .iter()
                        .find_map(|group| board::active_sheet(group, id))
                });
            let stage_width = ((width - 2. * gutter).max(1.)) * scale;
            let last = board.groups.len().saturating_sub(1);
            let mut dock = dock;
            let prompt_scope = self.board_prompt(&units).is_some();
            let mut groups = Vec::with_capacity(board.groups.len());
            for (position, group) in board.groups.iter().enumerate() {
                if prompt_scope {
                    break;
                }
                let Some(unit) = group.unit.as_ref() else {
                    continue;
                };
                let newest_group = position == last;
                let preview = (group.latest && scale >= 1.)
                    .then(|| self.atelier_image(state, unit, cx))
                    .flatten();
                let rows = self.atelier_lanes(
                    group,
                    columns,
                    (if group.latest { dock.take() } else { None }, gate_key),
                    palette,
                    preview,
                    (&geometry, &working, pulse.as_ref(), active),
                );
                groups.push(
                    column()
                        .id(format!("atelier-group-{}", unit.id))
                        .scene_probe(&format!("atelier-group-{}", unit.id))
                        .flex_none()
                        .w(px(stage_width))
                        .mx_auto()
                        .pt(px(if wide { 32. } else { 8. }))
                        .when(newest_group, |group| {
                            group.min_h_full().pb(px(floating + 24.))
                        })
                        .child(rows.flex_none()),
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
            if let Some(index) = anchored.filter(|_| !prompt_scope).and_then(|anchor| {
                board
                    .groups
                    .iter()
                    .position(|group| group.unit.as_ref().is_some_and(|unit| unit.id == anchor))
            }) {
                self.atelier_scroll
                    .scroll_to_top_of_item(groups_offset + index);
            }
            let map = (wide && height >= 640. && !board.groups.is_empty())
                .then(|| self.atelier_map(&board, gate_keys, geometry.clone(), palette));
            desk = desk.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(gutter))
                    .flex_wrap()
                    .gap_2()
                    .flex_none()
                    .min_h(px(32.))
                    .child(
                        div()
                            .id("atelier-board-count")
                            .scene_probe("atelier-board-count")
                            .text_size(px(tokens::LABEL.size))
                            .text_color(rgb(palette.secondary_ink))
                            .child(if self.board.filter != board::Filter::All {
                                format!("{} of {total} prompts", board.groups.len())
                            } else if total == 1 {
                                "1 resident prompt".into()
                            } else {
                                format!("{total} resident prompts")
                            }),
                    )
                    .child(self.board_controls(palette, prompt_scope))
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
            if let Some(unit) = self.board_prompt(&units) {
                let chips = self.board_chips(&units, &unit.id, palette);
                let lanes = self.board_lanes_view(
                    state,
                    &units,
                    &board,
                    unit,
                    palette,
                    chips,
                    (width - 2. * gutter).max(1.),
                    board::Zoom::at(scale),
                );
                return wrap(
                    desk.child(reveal(
                        div()
                            .id("atelier-desk")
                            .scene_probe("atelier-desk")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.atelier_scroll)
                            .px(px(gutter))
                            .pt_2()
                            .pb(px(floating + 24.))
                            .child(lanes)
                            .children(dock.take()),
                    ))
                    .child(footer(composer, spool, live))
                    .into_any_element(),
                );
            }
            let wires = wide.then(|| {
                flowing_wires(
                    geometry.clone(),
                    board
                        .groups
                        .iter()
                        .flat_map(|group| group.links.iter().map(move |link| (group, link)))
                        .map(|(group, link)| Wire {
                            highlighted: board::highlighted(group, link, active, input.session),
                            ..Wire::new(link, &working)
                        })
                        .collect(),
                    palette,
                    animate,
                    pulse,
                )
            });
            return wrap(
                desk.child(reveal(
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
                                        .text_size(px(crate::presentation::tokens::LABEL.size))
                                        .child(button)
                                }))
                                .when(groups.is_empty() && total > 0, |scroll| {
                                    scroll.child(
                                        kicker("No matching prompts. Choose All to return to the full Board.", palette)
                                            .px_4()
                                            .py_2(),
                                    )
                                })
                                .children(groups)
                                .children(dock.map(|dock| {
                                    div().flex_none().pb(px(floating + 24.)).child(dock)
                                })),
                        ),
                ))
                .child(footer(composer, spool, live).children(map))
                .into_any_element(),
            );
        }
        if let Some((from, _)) = &self.atelier_return
            && *from != self.atelier_view
        {
            let label = from.label();
            desk = desk.child(
                div().w_full().max_w(px(track)).mx_auto().child(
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
        if self.atelier_view != View::Timeline {
            self.atelier_fit.set([0.; 2]);
        } else if self.evidence.selected.is_some() && self.atelier_fit.get()[0] <= 0. {
            window.request_animation_frame();
        }
        if let Some(panel) = self.evidence_panel(
            state,
            evidence_width,
            f32::from(window.viewport_size().height),
            crate::presentation::shell_header_height(f32::from(window.viewport_size().width)),
            palette,
        ) {
            desk = desk.child(panel);
            if self.evidence.expanded {
                return wrap(desk.child(footer(composer, spool, live)).into_any_element());
            }
        }
        if let Some(line) = line {
            desk = desk.child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .w_full()
                    .max_w(px(896.))
                    .mx_auto()
                    .px_6()
                    .pt_3()
                    .pb_2()
                    .border_b_1()
                    .border_color(rgb(palette.divider))
                    .child(self.timeline_controls(&line, palette))
                    .when_some(state.chat.session.as_ref(), |line, session| {
                        line.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(20.))
                                .child(view::safe_text(&session.title)),
                        )
                    })
                    .children(self.atelier_gate_jump(&gate_keys, palette))
                    .child(
                        self.button(
                            "timeline-latest",
                            "Follow latest",
                            None,
                            Action::TimelineLatest,
                        )
                        .flex_none()
                        .text_size(px(tokens::LABEL.size))
                        .bg(rgb(palette.sheet))
                        .border_1()
                        .border_color(rgb(palette.divider))
                        .hover(move |style| crate::gpui_host::shell::raise(style, palette)),
                    ),
            );
            let mut decision = self.decision_dock(palette, window, cx);
            let margin = (evidence_width - 896.) / 2.;
            let index = (margin >= 180.)
                .then(|| self.timeline_index(&line, (margin - 24.).min(240.), palette));
            let scroll = &self.atelier_timeline_scroll;
            if self.reading.follows_tail() && scroll.max_offset().y + scroll.offset().y <= px(24.) {
                scroll.scroll_to_bottom();
            }
            return wrap(
                desk.child(reveal(
                    div()
                        .id("atelier-timeline-stack")
                        .scene_probe("atelier-timeline-stack")
                        .relative()
                        .child({
                            let fit = self.atelier_fit.clone();
                            drawing(
                                move |bounds, _, _| {
                                    let [_, panel] = fit.get();
                                    fit.set([f32::from(bounds.size.height), panel]);
                                },
                                |_, (), _, _| {},
                            )
                            .absolute()
                            .inset_0()
                        })
                        .flex_1()
                        .min_h(px(if self.evidence.compare.is_some() {
                            64.
                        } else {
                            108.
                        }))
                        .w_full()
                        .child(
                            div()
                                .id("timeline-history")
                                .size_full()
                                .overflow_y_scroll()
                                .track_scroll(&self.atelier_timeline_scroll)
                                .child(
                                    div()
                                        .w_full()
                                        .max_w(px(896.))
                                        .mx_auto()
                                        .px_6()
                                        .pt_2()
                                        .pb_2()
                                        .children(old_button)
                                        .when(line.rows.is_empty(), |d| d.child("No matching events. Choose Follow latest to restore the full Timeline."))
                                        .child(self.atelier_chronology(
                                            &line,
                                            &gate_keys,
                                            &mut decision,
                                            palette,
                                            animate,
                                        ))
                                        .children(decision),
                                ),
                        )
                        .children(index),
                ))
                .child(footer(composer, spool, live))
                .into_any_element(),
            );
        }
        let session = state
            .chat
            .selected_session
            .as_deref()
            .unwrap_or("session")
            .to_owned();
        let store = gpui_view::intelligent::store(&self.transcript_ui);
        let targeted = nav::reveal_key(window, cx, &session).filter(|key| {
            units.iter().any(|unit| {
                unit.blocks
                    .iter()
                    .any(|block| store.peek_key(&block.message, block.part, &block.block) == *key)
            })
        });
        if let Some(key) = targeted.or_else(|| {
            units.last().and_then(|unit| {
                let block = unit.blocks.iter().min_by_key(|block| block.part)?;
                Some(store.key_for(&block.message, block.part, &block.block))
            })
        }) {
            gpui_view::intelligent::BlockView::set_focus_stage_reveal(
                window,
                cx,
                self.scroll.clone(),
                session,
                key,
                self.focus_jump.is_none(),
            );
        }
        let dock = self.decision_dock(palette, window, cx);
        let tx = self.sender.clone();
        let save = Rc::new(move |revision, session, message, digest| {
            let _ = tx.try_send(Action::Save(revision, session, message, digest));
        });
        wrap(
            desk.child(reveal(
                column()
                    .id("atelier-focus-page")
                    .scene_probe("atelier-focus-page")
                    .relative()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .max_w(px(track + 2. * gpui_view::FOCUS_INSET))
                    .mx_auto()
                    .pt(px(if compact { 0. } else { 8. }))
                    .child({
                        self.transcript_ui.inset_next_bottom(0.);
                        gpui_view::focus_sheet(
                            state,
                            &units,
                            self.focus_jump.take(),
                            dock.map(IntoElement::into_any_element),
                            self.appearance,
                            palette,
                            gpui_view::frame_motion(),
                            submit,
                            save,
                            &self.transcript_ui,
                        )
                    }),
            ))
            .child(footer(composer, spool, live))
            .into_any_element(),
        )
    }

    fn live_row(
        &self,
        messages: &[ui::Message],
        unit: Option<&atelier::Unit>,
        palette: ShellPalette,
    ) -> AnyElement {
        let elapsed = unit.and_then(|unit| {
            let now = super::shell::now_ms();
            (unit.started > 1_000_000_000_000 && now >= unit.started).then(|| {
                let seconds = (now - unit.started) / 1000;
                format!("{:02}:{:02}", seconds / 60, seconds % 60)
            })
        });
        let steps = unit
            .map(|unit| unit.steps)
            .filter(|steps| *steps > 0)
            .map(|steps| {
                if steps == 1 {
                    "1 step".to_owned()
                } else {
                    format!("{steps} steps")
                }
            });
        let detail = [steps, gpui_view::live_activity(messages)]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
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
            .when(self.atelier_view == View::Canvas, |row| {
                row.relative()
                    .block_mouse_except_scroll()
                    .bg(rgb(palette.canvas))
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom(gpui::relative(1.))
                            .h(px(tokens::RELATED))
                            .bg(gpui::linear_gradient(
                                180.,
                                gpui::linear_color_stop(shell::alpha(palette.canvas, 0.), 0.),
                                gpui::linear_color_stop(rgb(palette.canvas), 1.),
                            )),
                    )
            })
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
                    .font_family(crate::fonts::MONO_FAMILY)
                    .text_size(px(12.))
                    .text_color(rgb(palette.secondary_ink))
                    .when(!detail.is_empty(), |row| row.child(detail)),
            )
            .children(elapsed.map(|elapsed| {
                div()
                    .flex_none()
                    .font_family(crate::fonts::MONO_FAMILY)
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
                    .hover(move |style| crate::gpui_host::shell::raise(style, palette))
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
                        Lane::Gate => (palette.warning_tonal, palette.warning_graphic),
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
        .h(px(76.));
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
                    .child(kicker("MINIMAP", palette).text_size(px(10.)))
                    .child(map)
                    .on_click(move |event, window, cx| {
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
                                window.refresh();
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
                    .font_family(crate::fonts::MONO_FAMILY)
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
            .text_size(px(tokens::LABEL.size))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .px(px(tokens::RELATED))
            .py_1()
            .flex_none()
            .text_color(rgb(palette.warning_ink))
            .bg(rgb(palette.warning_tonal))
            .border_color(rgb(palette.warning_graphic))
            .rounded(px(tokens::RADIUS_CONTROL))
            .hover(move |style| crate::gpui_host::shell::raise(style, palette))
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
        paint: (&Geometry, &HashSet<&str>, Option<&BoardPulse>, Option<&str>),
    ) -> Div {
        let (mut gate, key) = gate;
        let (geometry, working, pulse, active) = paint;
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
                .gap(px(16. * scale));
            for lane in line {
                let (title, offset) = match lane {
                    Lane::Prompt => ("01 · PROMPT", 64.),
                    Lane::Agents => ("02 · AGENTS", 112.),
                    Lane::Artifacts => ("03 · ARTIFACTS", 48.),
                    Lane::Gate => ("04 · GATE", 128.),
                };
                let mut track = column()
                    .min_w_0()
                    .flex_1()
                    .flex_basis(px(0.))
                    .gap(px(16. * scale));
                if wide {
                    track = track.mt(px((offset - 32.) * scale));
                }
                let Some((_, entries)) = model.lanes.iter().find(|(kind, _)| *kind == lane) else {
                    row = row.child(track);
                    continue;
                };
                let note = match lane {
                    Lane::Prompt => shell::relative_time(shell::now_ms(), unit.started),
                    Lane::Agents => {
                        let count = entries
                            .iter()
                            .filter(|entry| working.contains(entry.id.as_str()))
                            .count();
                        (count > 0).then(|| format!("{count} active"))
                    }
                    Lane::Artifacts => Some(format!(
                        "{} {}",
                        entries.len(),
                        if entries.len() == 1 {
                            "result"
                        } else {
                            "results"
                        }
                    )),
                    Lane::Gate => Some("action required".to_owned()),
                };
                let tint = match lane {
                    Lane::Gate => palette.warning_ink,
                    Lane::Agents => palette.current_ink,
                    _ => palette.secondary_ink,
                };
                track = track.scene_probe(lane.label()).child(
                    div()
                        .scene_probe(&format!("lane-title-{}", lane.label()))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_1()
                        .px_1()
                        .h(px(16. * scale))
                        .text_size(px(tokens::LABEL.size * scale))
                        .line_height(px(16. * scale))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(if lane == Lane::Gate {
                            tint
                        } else {
                            palette.tertiary_ink
                        }))
                        .child(div().flex_none().child(title))
                        .children(note.map(|text| {
                            div().min_w_0().truncate().text_color(rgb(tint)).child(text)
                        })),
                );
                for (depth, placed) in entries.iter().enumerate() {
                    let wave = lane_order(lane) + depth;
                    let focus = &self.atelier_sheets[&placed.id];
                    let is_working = working.contains(placed.id.as_str());
                    let selected = active == Some(placed.id.as_str());
                    let inspected = self.board.inspected.as_ref() == Some(&placed.id);
                    let zoom = if inspected {
                        board::Zoom::Detail
                    } else {
                        board::Zoom::at(scale)
                    };
                    let card = sheet_body(
                        &placed.sheet,
                        unit,
                        child_count,
                        palette,
                        scale,
                        zoom,
                        pulse.filter(|_| is_working),
                    );
                    let card = if matches!(placed.sheet, Sheet::Agent) {
                        card.children(gpui_view::intelligent::board_lines(
                            &self.transcript_ui,
                            &unit.blocks,
                            palette,
                        ))
                    } else {
                        card
                    };
                    let action = match &placed.sheet {
                        Sheet::Gate(raised) => self.state.connection.revision().map(|revision| {
                            Action::OpenRequest(RequestKey {
                                revision,
                                owner_session_id: raised.owner.clone(),
                                id: raised.key.clone(),
                            })
                        }),
                        Sheet::More(_) => Some(Action::Companion(companion::Action::Show(
                            crate::companion::Tab::Activity,
                        ))),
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
                    let mut paper = column()
                        .id(selector.clone())
                        .scene_probe(&selector)
                        .relative()
                        .min_w_0()
                        .on_hover({
                            let hover = self.board.hover.clone();
                            let key = placed.id.clone();
                            move |inside, window, _| {
                                let mut hovered = hover.borrow_mut();
                                if *inside {
                                    *hovered = Some(key.clone());
                                } else if hovered.as_ref() == Some(&key) {
                                    *hovered = None;
                                }
                                window.refresh();
                            }
                        })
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
                                .border_1()
                                .border_color(rgb(if is_working || selected || inspected {
                                    palette.accent_graphic
                                } else {
                                    palette.divider
                                }))
                                .bg(if is_working {
                                    rgb(palette.current).into()
                                } else if matches!(placed.sheet, Sheet::Subagent(_)) {
                                    rgb(palette.chrome).into()
                                } else {
                                    super::shell::sheen(palette)
                                })
                                .shadow(shadows(super::shell::paper_shadow(palette)))
                                .hover(move |style| {
                                    style.shadow(shadows(super::shell::hovered(palette)))
                                })
                        })
                        .when(gate_sheet, |paper| {
                            paper
                                .rounded(px(8.))
                                .bg(rgb(palette.sheet))
                                .border_1()
                                .border_color(rgb(super::shell::gate_edge(
                                    palette,
                                    super::shell::GATE_REST_BREATH,
                                )))
                                .shadow(super::shell::gate_glow(
                                    palette.warning_graphic,
                                    super::shell::GATE_REST_BREATH,
                                ))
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
                        let mut row = div()
                            .flex()
                            .flex_wrap()
                            .gap_1()
                            .min_w_0()
                            .pt_2()
                            .border_t_1()
                            .border_color(rgb(palette.divider));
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
                                    .gap_2()
                                    .px_3()
                                    .pb_3()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .line_clamp(3)
                                            .text_ellipsis()
                                            .text_size(px(15.))
                                            .line_height(px(21.))
                                            .text_color(rgb(palette.ink))
                                            .child(view::safe_text(&raised.title)),
                                    )
                                    .child(row),
                            );
                    } else if let Some(action) = action.filter(|_| !has_editor) {
                        let inspectable = matches!(
                            placed.sheet,
                            Sheet::Prompt | Sheet::Agent | Sheet::Subagent(_) | Sheet::Diff { .. }
                        );
                        let label = sheet_label(placed, unit);
                        let (trigger, name) = if inspectable {
                            (
                                Action::Board(board::Action::Inspect(placed.id.clone())),
                                format!(
                                    "{} {} sheet",
                                    if inspected { "Collapse" } else { "Inspect" },
                                    match &placed.sheet {
                                        Sheet::Subagent(child) => view::safe_text(&child.title),
                                        Sheet::Agent => view::safe_text(
                                            unit.agent.as_deref().unwrap_or("Agent")
                                        ),
                                        Sheet::Diff { .. } => "captured changes".into(),
                                        _ => "prompt".into(),
                                    }
                                ),
                            )
                        } else {
                            (action.clone(), label.clone())
                        };
                        let tx = self.sender.clone();
                        let activate = Rc::new(move || {
                            let _ = tx.try_send(trigger.clone());
                        });
                        let button = gpui_view::action_button_with_body(
                            format!("atelier-open-{}", placed.id),
                            card,
                            name,
                            inspectable.then_some(inspected),
                            activate,
                        )
                        .aria_description(gpui_view::said(sheet_words(&placed.sheet, unit)))
                        .track_focus(focus)
                        .w_full()
                        .min_w_0()
                        .p(px(match placed.sheet {
                            Sheet::Diff { .. } => 0.,
                            Sheet::Shells { .. } => 8.,
                            _ => 16. * scale,
                        }))
                        .hover(move |style| crate::gpui_host::shell::raise(style, palette));
                        let targets = neighbors
                            .iter()
                            .filter_map(|(key, id)| {
                                self.atelier_sheets
                                    .get(id)
                                    .map(|focus| (*key, focus.clone()))
                            })
                            .collect::<Vec<_>>();
                        let tx = self.sender.clone();
                        let source = focus.clone();
                        let sheet = placed.id.clone();
                        paper = paper.child(button).on_key_down(move |event, window, cx| {
                            let stroke = &event.keystroke;
                            if stroke.modifiers != Default::default() {
                                return;
                            }
                            if inspected && stroke.key == "escape" && !event.is_held {
                                let _ = tx
                                    .try_send(Action::Board(board::Action::Inspect(sheet.clone())));
                                window.focus(&source, cx);
                                cx.stop_propagation();
                            } else if let Some((_, handle)) =
                                targets.iter().find(|(key, _)| *key == stroke.key)
                            {
                                window.focus(handle, cx);
                                cx.stop_propagation();
                            }
                        });
                        if let Sheet::Shells { shells, .. } = &placed.sheet {
                            paper = paper.child(
                                column().min_w_0().gap_1().px_2().pb_2().children(
                                    shells
                                        .iter()
                                        .map(|attempt| self.board_attempt(attempt, zoom, palette)),
                                ),
                            );
                        } else if inspected {
                            paper = paper.child(
                                shell::text_action(
                                    self.button(
                                        format!("board-open-{}", placed.id),
                                        label,
                                        None,
                                        action,
                                    ),
                                    palette,
                                )
                                .mx_2()
                                .mb_2(),
                            );
                        }
                    } else {
                        paper = paper.child(div().p_3().child(card));
                    }
                    if matches!(placed.sheet, Sheet::Prompt) {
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
                            });
                        let workspace = self
                            .state
                            .chat
                            .session
                            .as_ref()
                            .and_then(|session| session.directory.as_deref())
                            .map(shell::basename);
                        paper = paper.child(
                            column()
                                .gap_2()
                                .px(px(16. * scale))
                                .pb(px(12. * scale))
                                .children(preview.take())
                                .child(attachments)
                                .child(
                                    div()
                                        .border_t_1()
                                        .border_color(rgb(palette.divider))
                                        .pt_2()
                                        .flex()
                                        .gap_2()
                                        .items_center()
                                        .justify_between()
                                        .children(workspace.map(|name| kicker(name, palette)))
                                        .child(kicker(
                                            format!(
                                                "{} {}",
                                                unit.tools,
                                                if unit.tools == 1 { "tool" } else { "tools" }
                                            ),
                                            palette,
                                        )),
                                ),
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
                    let sheet = match &placed.sheet {
                        Sheet::Gate(raised) => motion::feedback(
                            paper,
                            format!("atelier-gate-nudge-{}", raised.key),
                            motion::Settle::Attention,
                            palette,
                            8.,
                        ),
                        _ => self.reveals.reveal(paper, &placed.id, wave),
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

fn lane_order(lane: Lane) -> usize {
    match lane {
        Lane::Prompt => 0,
        Lane::Agents => 1,
        Lane::Artifacts => 2,
        Lane::Gate => 3,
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

fn sheet_label(placed: &Placed, unit: &atelier::Unit) -> String {
    match &placed.sheet {
        Sheet::Prompt => "Open prompt in Focus Sheet".into(),
        Sheet::Agent => format!(
            "Open {} in Focus Sheet",
            unit.agent.as_deref().unwrap_or("response")
        ),
        Sheet::Subagent(child) => format!("Open {} in Focus Sheet", view::safe_text(&child.title)),
        Sheet::More(count) => format!("Show {count} more in Activity"),
        Sheet::Diff { .. } => "Open captured changes".into(),
        Sheet::Shells { .. } => "Open all shell calls in Focus".into(),
        Sheet::Gate(gate) => format!("Review {}", view::safe_text(&gate.title)),
        Sheet::Live(live) => format!("Open live control · {}", live.title),
    }
}

fn sheet_words(sheet: &Sheet, unit: &atelier::Unit) -> String {
    let mut words = Vec::new();
    match sheet {
        Sheet::Prompt => words.extend(unit.prompt.clone()),
        Sheet::Agent => {
            words.push(format!("{:?}", unit.status));
            words.extend(unit.answer.clone());
            words.extend(unit.failure().map(str::to_owned));
        }
        Sheet::Subagent(child) => {
            words.push(child.status.clone());
            words.extend(child.progress.clone());
        }
        Sheet::Diff {
            files,
            additions,
            deletions,
            excerpt,
            ..
        } => {
            words.push(format!("+{additions} −{deletions}"));
            words.extend(files.iter().map(|file| file.path.clone()));
            words.extend(excerpt.iter().map(|change| change.text.clone()));
        }
        Sheet::Gate(gate) => words.push(gate.title.clone()),
        Sheet::Live(live) => {
            words.push(live.state.to_string());
            words.extend(live.step.clone());
            words.extend(live.outcome.clone());
            if live.decisions > 0 {
                words.push("Decision waiting on this Mac".into());
            }
        }
        Sheet::More(_) | Sheet::Shells { .. } => {}
    }
    view::safe_text(&words.join("\n"))
}

fn gate_header(gate: &Gate, palette: ShellPalette) -> Div {
    shell::state_mark(gate.kind, palette.warning_ink, palette.warning_graphic)
        .px_3()
        .py_2()
}

fn kicker(label: impl Into<SharedString>, palette: ShellPalette) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_size(px(tokens::LABEL.size))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(rgb(palette.secondary_ink))
        .child(label.into())
}

fn sheet_body(
    sheet: &Sheet,
    unit: &atelier::Unit,
    child_count: usize,
    palette: ShellPalette,
    scale: f32,
    zoom: board::Zoom,
    pulse: Option<&BoardPulse>,
) -> Div {
    let text = |label: &str| {
        div()
            .text_size(px(13. * scale))
            .text_color(rgb(palette.secondary_ink))
            .line_height(px(19. * scale))
            .line_clamp(zoom.lines())
            .text_ellipsis()
            .child(view::safe_text(label))
    };
    let code = |label: &str| {
        div()
            .min_w_0()
            .font_family(crate::fonts::MONO_FAMILY)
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
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(rgb(ink))
            .text_size(px(tokens::LABEL.size * scale))
            .child({
                let dot = div().size(px(6.)).rounded_full();
                if let Some(phase) = pulse.cloned() {
                    motion::running_dot(dot, graphic, move || phase.get())
                } else {
                    dot.bg(rgb(graphic))
                }
            })
            .child(view::safe_text(label))
    };
    let pill = |value: Status| match value {
        Status::Running => status("Running", palette.current_ink, palette.accent_graphic),
        Status::Done => status("Done", palette.success_ink, palette.success_graphic),
        Status::Interrupted => status("Interrupted", palette.warning_ink, palette.warning_graphic),
        Status::Failed => status("Failed", palette.danger_ink, palette.danger_graphic),
    };
    let heading = |name: &str, detail: Div| {
        div()
            .flex()
            .items_center()
            .min_w_0()
            .gap_2()
            .justify_between()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(15. * scale))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(view::safe_text(name)),
            )
            .child(detail)
    };
    let delta = |added, removed| {
        div()
            .flex()
            .flex_none()
            .gap_2()
            .font_family(crate::fonts::MONO_FAMILY)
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
        Sheet::Prompt => card
            .child(status(
                "USER INTENT",
                palette.current_ink,
                palette.accent_graphic,
            ))
            .when_some(unit.prompt.as_deref(), |card, prompt| {
                card.child(
                    div()
                        .text_size(px(15. * scale))
                        .line_height(px(22. * scale))
                        .line_clamp(zoom.lines())
                        .text_ellipsis()
                        .child(view::safe_text(prompt)),
                )
            })
            .when(
                unit.prompt.is_none() && unit.attachments.is_empty(),
                |card| card.child(text("Earlier prompt is outside this window")),
            ),
        Sheet::Agent => card
            .child(heading(
                unit.agent.as_deref().unwrap_or("Agent"),
                pill(unit.status),
            ))
            .when_some(unit.preview_notice(), |card, notice| {
                card.child(text(notice))
            })
            .when_some(
                unit.answer
                    .as_deref()
                    .filter(|_| zoom != board::Zoom::Overview),
                |card, answer| card.child(text(answer)),
            )
            .when_some(unit.failure(), |card, reason| {
                card.child(text(reason).text_color(rgb(palette.danger_ink)))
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
            ),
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
            card.child(heading(child.agent.as_deref().unwrap_or("Subagent"), state))
                .child(text(&child.title))
                .when_some(
                    child
                        .progress
                        .as_deref()
                        .filter(|_| zoom != board::Zoom::Overview),
                    |card, progress| {
                        card.child(if zoom == board::Zoom::Detail {
                            text(progress)
                        } else {
                            code(progress).text_color(rgb(palette.secondary_ink))
                        })
                    },
                )
        }
        Sheet::More(count) => card.child(text(&format!("+{count} more in Activity"))),
        Sheet::Diff {
            files,
            hidden,
            additions,
            deletions,
            excerpt,
        } => {
            let count = files.len() + *hidden;
            card.gap_0()
                .rounded(px(8.))
                .overflow_hidden()
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .min_w_0()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .bg(rgb(palette.hover))
                        .border_b_1()
                        .border_color(rgb(palette.divider))
                        .child(code(if count == 1 {
                            &files[0].path
                        } else {
                            "Changed files"
                        }))
                        .child(delta(*additions, *deletions)),
                )
                .when(
                    !excerpt.is_empty() && zoom != board::Zoom::Overview,
                    |card| {
                        card.child(
                            column()
                                .gap(px(2.))
                                .bg(rgb(palette.recess))
                                .rounded(px(6.))
                                .p_2()
                                .children(excerpt.iter().map(|change| {
                                    let (ink, well) = match change.kind {
                                        DiffKind::Added => {
                                            (palette.success_ink, palette.success_tonal)
                                        }
                                        DiffKind::Removed => {
                                            (palette.danger_ink, palette.danger_tonal)
                                        }
                                        _ => (palette.secondary_ink, palette.recess),
                                    };
                                    div()
                                        .min_w_0()
                                        .px_2()
                                        .py(px(1.))
                                        .line_clamp(4)
                                        .text_ellipsis()
                                        .line_height(px(18. * scale))
                                        .font_family(crate::fonts::MONO_FAMILY)
                                        .text_size(px(11. * scale))
                                        .bg(rgb(well))
                                        .text_color(rgb(ink))
                                        .child(view::safe_text(&change.text))
                                })),
                        )
                    },
                )
                .when(count > 1 && zoom != board::Zoom::Overview, |card| {
                    card.child(
                        column()
                            .gap(px(2.))
                            .border_t_1()
                            .border_color(rgb(palette.divider))
                            .px_3()
                            .py_2()
                            .children(files.iter().map(|file| {
                                div()
                                    .scene_probe(&format!("atelier-diff-file:{}", file.path))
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
                })
        }
        Sheet::Shells { hidden, .. } => card.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(kicker("SHELL", palette))
                .child(
                    kicker(
                        if *hidden > 0 {
                            format!("+{hidden} more in Focus")
                        } else {
                            "Open in Focus".into()
                        },
                        palette,
                    )
                    .text_color(rgb(palette.current_ink)),
                ),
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
                    .text_color(rgb(palette.current_ink)),
            ),
        Sheet::Live(live) => card
            .child(status(
                "LIVE CONTROL",
                palette.current_ink,
                palette.accent_graphic,
            ))
            .child(text(&live.title).text_color(rgb(palette.ink)))
            .child(
                shell::state_mark(
                    live.state.clone(),
                    palette.warning_ink,
                    palette.warning_graphic,
                )
                .when(live.state == "Active", |mark| {
                    mark.text_color(rgb(palette.success_ink))
                }),
            )
            .when_some(live.step.as_deref(), |card, step| card.child(code(step)))
            .when_some(live.outcome.as_deref(), |card, outcome| {
                card.child(text(outcome))
            })
            .when(live.decisions > 0, |card| {
                card.child(
                    kicker("Decision waiting on this Mac", palette)
                        .text_color(rgb(palette.warning_ink)),
                )
            }),
    }
}

pub(super) const DESK_PITCH: f32 = 22.;
pub(super) const DESK_DOT: f32 = 1.3;

fn desk_axis(extent: f32) -> impl Iterator<Item = f32> {
    (0..)
        .map(|index| DESK_PITCH / 2. + index as f32 * DESK_PITCH)
        .take_while(move |centre| *centre < extent)
}

#[cfg(any(test, feature = "visual-fixture"))]
pub(super) fn desk_cell(coordinate: f32) -> f32 {
    (coordinate / DESK_PITCH).floor() * DESK_PITCH + DESK_PITCH / 2.
}

pub(super) fn dotted_desk(palette: ShellPalette) -> impl IntoElement {
    drawing(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let width = f32::from(bounds.size.width).max(0.);
            let height = f32::from(bounds.size.height).max(0.);
            for x in desk_axis(width) {
                for y in desk_axis(height) {
                    let u = x / width - 0.5;
                    let v = y / height - 0.4;
                    let opacity = (1. - 1.3 * (u * u + v * v)).clamp(0.3, 1.);
                    let origin =
                        bounds.origin + point(px(x - DESK_DOT / 2.), px(y - DESK_DOT / 2.));
                    window.paint_quad(gpui::fill(
                        Bounds::new(origin, size(px(DESK_DOT), px(DESK_DOT))),
                        shell::alpha(palette.dot, opacity),
                    ));
                    let violet = (1. - 3.2 * (u * u + (v + 0.3) * (v + 0.3))).max(0.);
                    if violet > 0. {
                        window.paint_quad(gpui::fill(
                            Bounds::new(origin, size(px(DESK_DOT), px(DESK_DOT))),
                            shell::alpha(palette.accent_graphic, 0.22 * violet),
                        ));
                    }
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
    let color = palette.warning_graphic;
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
                super::shell::alpha(palette.warning_ink, 0.8 * fade),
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
    highlighted: bool,
}

impl Wire {
    fn new(link: &atelier::Link, working: &HashSet<&str>) -> Self {
        Self {
            link: link.clone(),
            working: link.tone == atelier::Tone::Structure && working.contains(link.to.as_str()),
            highlighted: false,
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
    visible: Option<Rc<Cell<bool>>>,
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
            for Wire {
                link,
                working,
                highlighted,
            } in wires.iter()
            {
                let Some((from, to)) = geometry.get(&link.from).zip(geometry.get(&link.to)) else {
                    continue;
                };
                if !from
                    .union(to)
                    .dilate(px(BOW + 12.))
                    .intersects(&window.content_mask().bounds)
                {
                    continue;
                }
                if (*working || link.tone == atelier::Tone::Pending)
                    && let Some(visible) = &visible
                {
                    visible.set(true);
                }
                if link.tone == atelier::Tone::Pending {
                    let curve = pending_curve(&link.from, from, to);
                    if *highlighted {
                        stroke_line(
                            window,
                            &curve,
                            7.,
                            shell::alpha(palette.warning_graphic, 0.22),
                        );
                    }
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
                    atelier::Tone::Pending => palette.warning_graphic,
                    atelier::Tone::Settled => palette.success_graphic,
                };
                let partial;
                let shown = if motion.progress < 1. {
                    partial = trace(&curve, 0., length(&curve) * motion.progress);
                    &partial[..]
                } else {
                    &curve
                };
                if *highlighted {
                    stroke_line(window, shown, 7., shell::alpha(color, 0.2));
                }
                stroke_line(
                    window,
                    shown,
                    if *highlighted { 2.5 } else { 1.25 },
                    rgb(color).into(),
                );
                if *working && let Some(cycle) = motion.cycle {
                    let phase = (cycle + unit(key_hash(&link.to), 24)).fract();
                    let highlight = working_trace(&curve, phase);
                    stroke_line(window, &highlight, 6., super::shell::alpha(color, 0.28));
                    stroke_line(window, &highlight, 2., rgb(palette.current_ink).into());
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
                if !a
                    .union(b)
                    .dilate(px(18.))
                    .intersects(&window.content_mask().bounds)
                {
                    continue;
                }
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
    pulse: Option<BoardPulse>,
) -> AnyElement {
    if !animate || links.is_empty() {
        return wires(geometry, links, palette, CALM, None).into_any_element();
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
                None,
            )
        };
        return super::motion::draw_in(
            frame(0.),
            gpui::ElementId::Name(format!("atelier-wires-{id}").into()),
            frame,
        );
    }
    let visible = Rc::new(Cell::new(false));
    super::motion::pulse(
        gpui::ElementId::Name("atelier-board-wires".into()),
        Some(visible.clone()),
        move |delta| {
            if let Some(phase) = &pulse {
                let steps = super::motion::PULSE_PERIOD.as_secs_f32() * 15.;
                phase.set((delta * steps).floor() / steps);
            }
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
                Some(visible),
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_desk_dots_follow_the_reference_22pt_grid_of_1_3pt_dots() {
        assert_eq!((DESK_PITCH, DESK_DOT), (22., 1.3));
        assert_eq!(desk_axis(50.).collect::<Vec<_>>(), [11., 33.]);
        assert_eq!(desk_axis(11.).count(), 0);
    }

    #[test]
    fn a_sampled_coordinate_snaps_to_the_centre_of_its_desk_cell() {
        assert_eq!(desk_cell(0.), 11.);
        assert_eq!(desk_cell(21.9), 11.);
        assert_eq!(desk_cell(22.), 33.);
        assert_eq!(desk_cell(100.), 99.);
    }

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

    fn running_units() -> Vec<atelier::Unit> {
        atelier::units(
            &[ui::Message {
                id: "prompt".into(),
                created: 1,
                streaming: false,
                author: "You".into(),
                text: "Check the layout".into(),
                from_user: true,
                delivery: ui::DeliveryStatus::Read,
                parts: Vec::new(),
                rating: None,
            }],
            true,
        )
    }

    #[gpui::test]
    fn running_board_dot_echo_expands_and_fades_without_a_second_loop(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Agent(atelier::Unit, Rc<Cell<Option<f32>>>);

        impl Render for Agent {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let palette = presentation::shell_palette("dark", true);
                motion::begin_frame();
                let pulse = self.1.get().map(|delta| Rc::new(Cell::new(delta)));
                div().w(px(300.)).p_4().child(sheet_body(
                    &Sheet::Agent,
                    &self.0,
                    0,
                    palette,
                    1.,
                    board::Zoom::Reading,
                    pulse.as_ref(),
                ))
            }
        }

        let unit = running_units().pop().unwrap();
        let phase = Rc::new(Cell::new(None));
        let (_, cx) = cx.add_window_view(|_, _| Agent(unit, phase.clone()));
        let mut sample = |delta| {
            cx.update(|window, cx| {
                phase.set(delta);
                window.refresh();
                window.draw(cx).clear(cx);
                let scale = window.scale_factor();
                let quads = window.painted_quads();
                let dot = quads
                    .iter()
                    .find(|q| {
                        q.bounds.size.width.0 == 6. * scale && q.bounds.size.height.0 == 6. * scale
                    })
                    .expect("the Board retains its 6pt status dot");
                let echo_top_strips = quads
                    .iter()
                    .filter(|q| {
                        q.border_widths.top.0 == scale
                            && q.bounds.center() == dot.bounds.center()
                            && q.content_mask.bounds.origin == q.bounds.origin
                    })
                    .collect::<Vec<_>>();
                assert_eq!(motion::running(), 0, "reuse the wire pulse");
                assert_eq!(
                    echo_top_strips.len(),
                    usize::from(delta.is_some_and(|phase| phase > 0. && phase < 1.)),
                    "only a running Board dot paints an outward echo"
                );
                (
                    dot.bounds,
                    echo_top_strips
                        .first()
                        .map(|q| (q.bounds.size.width.0 / scale, q.border_color.a)),
                )
            })
        };
        let (bounds, Some((early, bright))) = sample(Some(0.2)) else {
            panic!("missing early echo")
        };
        let (later, Some((late, faint))) = sample(Some(0.8)) else {
            panic!("missing late echo")
        };
        assert_eq!(bounds, later);
        assert!(6. < early && early < late && late <= 16.);
        assert!(bright > faint && faint > 0.);
        for still in [None, Some(0.), Some(1.)] {
            assert_eq!(sample(still), (bounds, None));
        }
    }

    #[test]
    fn board_wires_loop_for_reported_work_without_a_pending_gate() {
        let units = running_units();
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
            live: None,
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

#[cfg(test)]
mod spoken_tests {
    use super::*;

    #[test]
    fn a_board_sheet_is_described_by_the_prompt_and_answer_it_draws() {
        let mut unit = atelier::units(
            &[ui::Message {
                id: "prompt".into(),
                created: 1,
                streaming: false,
                author: "You".into(),
                text: "Check the layout".into(),
                from_user: true,
                delivery: ui::DeliveryStatus::Read,
                parts: Vec::new(),
                rating: None,
            }],
            true,
        )
        .remove(0);
        unit.answer = Some("The sidebar overlaps the composer".into());
        assert!(sheet_words(&Sheet::Prompt, &unit).contains("Check the layout"));
        assert!(sheet_words(&Sheet::Agent, &unit).contains("The sidebar overlaps the composer"));
    }
}
