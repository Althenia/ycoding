use super::{
    desk::{self, MONO, Status, Tone},
    *,
};
use crate::{presentation::ShellPalette, team, team_control::Target, ui::Team, view::safe_text};
use gpui::{Entity, FontWeight, px};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Default)]
struct Selection {
    view: team::TeamView,
    blockers: bool,
}

#[derive(IntoElement)]
pub(super) struct Page {
    pub(super) state: ui::State,
    pub(super) submit: Rc<dyn Fn(Intent)>,
    pub(super) palette: ShellPalette,
    pub(super) open_request: Option<Rc<dyn Fn(RequestKey)>>,
}

fn state_status(status: &str) -> Status {
    match status {
        "running" | "starting" => Status::Running,
        "waiting" => Status::Waiting,
        "failed" | "lost" => Status::Failed,
        "completed" => Status::Done,
        _ => Status::Quiet,
    }
}

impl RenderOnce for Page {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = self.palette;
        let col = || div().flex().flex_col().min_w_0().gap_2();
        let wide = window.viewport_size().width >= px(900.);
        let mut root = col()
            .id("team-view")
            .role(Role::Group)
            .aria_label(team::TITLE)
            .flex_1()
            .min_h_0()
            .gap_4()
            .pt_6();
        let master_id = self.state.chat.session.as_ref().map(|session| &session.id);
        let display_source = master_id.filter(|_| {
            matches!(
                self.state.connection.phase,
                ui::ConnectionPhase::Ready { .. } | ui::ConnectionPhase::Reconnecting
            )
        });
        let team_data = (self.state.page == ui::Page::Team)
            .then(|| crate::view::displayable_at(&self.state.team, &self.state.connection))
            .flatten()
            .filter(|(team, _)| Some(&team.session_id) == master_id);
        let data = team_data.map(|(team, _)| team);
        let actionable_revision = team_data.and_then(|(_, revision)| revision);
        let selection = display_source.map(|id| {
            window.use_keyed_state(SharedString::from(format!("team-{id}")), cx, |_, _| {
                Selection::default()
            })
        });
        let mut controls = div().flex().flex_wrap().gap_3().items_center();
        if let Some(selection) = &selection {
            let current = selection.read(cx).view.layout;
            controls = controls.child(desk::segmented(
                "team-layout",
                team::Layout::ALL
                    .into_iter()
                    .map(|layout| {
                        let select = selection.clone();
                        let activate: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
                            select.update(cx, |state, cx| {
                                state.view.layout = layout;
                                cx.notify();
                            });
                        });
                        let key = match layout {
                            team::Layout::Table => "table",
                            team::Layout::Grid => "grid",
                        };
                        (key, layout.label().to_owned(), current == layout, activate)
                    })
                    .collect(),
                32.,
                palette,
            ));
        }
        let heading = div()
            .flex()
            .flex_wrap()
            .items_end()
            .justify_between()
            .gap_3()
            .pb_4()
            .border_b_1()
            .border_color(rgb(palette.divider))
            .child(desk::page_title("Team · Session family", "Team", palette).flex_none());
        let summary = div()
            .text_size(px(crate::presentation::tokens::LABEL.size))
            .line_height(px(16.))
            .text_color(rgb(palette.secondary_ink))
            .child(team::summary(data));
        let mut controls = controls;
        if selection.is_some() {
            if self.state.connection.revision().is_some() {
                let refresh = self.submit.clone();
                controls = controls.child(desk::pill(
                    "team-refresh".into(),
                    "Refresh Team",
                    Tone::Quiet,
                    32.,
                    palette,
                    Rc::new(move || refresh(Intent::Refresh)),
                ));
            } else {
                controls = controls.child(
                    super::disabled_button(
                        "team-refresh".into(),
                        "Refresh Team",
                        "Refresh Team".into(),
                    )
                    .text_color(rgb(palette.secondary_ink)),
                );
            }
        }
        root = root.child(
            heading.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .justify_between()
                    .when(!wide, |line| line.w_full())
                    .child(summary)
                    .child(controls.flex_none()),
            ),
        );
        let (Some(_), Some(selection), Some(data)) = (display_source, selection, data) else {
            let (label, role) = match (&self.state.team, display_source) {
                (_, None) => ("Open a Session to see its Team.".into(), Role::Status),
                (Read::Loading, _) => ("Reading direct subagents…".into(), Role::Status),
                (Read::Failed(error), _) => (safe_text(error), Role::Alert),
                _ => ("Team activity unavailable.".into(), Role::Status),
            };
            return root.child(
                div()
                    .id("team-read-status")
                    .role(role)
                    .text_size(px(14.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(label),
            );
        };

        let data = Arc::new(data.clone());
        let state = selection.read(cx);
        let selected = state.view.selected(&data);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as u64);
        let master_title = self
            .state
            .chat
            .session
            .as_ref()
            .map(|session| safe_text(&session.title));
        let mut roster = col()
            .id("team-roster")
            .debug_selector(|| "team-roster".into())
            .role(Role::Group)
            .aria_label("Direct subagents")
            .gap_3();
        if let Some(master) = master_id {
            let session = self.state.chat.session.as_ref();
            let (label, status) = match session {
                Some(row) if row.waiting => ("waiting", Status::Waiting),
                Some(row) if row.running => ("running", Status::Running),
                _ => ("idle", Status::Quiet),
            };
            roster = roster
                .child(desk::stat_label("MASTER SESSION", palette))
                .child(
                    desk::sheet_card(palette)
                        .debug_selector(|| "team-master-row".into())
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .px_4()
                        .py_3()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(desk::SERIF)
                                .text_size(px(20.))
                                .line_height(px(28.))
                                .text_color(rgb(palette.ink))
                                .child(safe_text(
                                    session
                                        .map_or(master.as_str(), |session| session.title.as_str()),
                                )),
                        )
                        .child(
                            div()
                                .font_family(MONO)
                                .text_size(px(12.))
                                .text_color(rgb(palette.tertiary_ink))
                                .child(safe_text(master)),
                        )
                        .child(
                            desk::status_chip(master, label, status, palette).debug_selector({
                                let id = format!("team-chip-{master}");
                                move || id
                            }),
                        ),
                );
        }
        let blockers = team::blockers(&data);
        let show_blockers = state.blockers;
        let toggle = selection.clone();
        let label = team::blockers_label(blockers.len());
        roster = roster.child(
            div().flex().child(
                button(
                    "team-blockers".into(),
                    &label,
                    label.clone(),
                    None,
                    palette,
                    move |cx| {
                        toggle.update(cx, |state, cx| {
                            state.blockers = !state.blockers;
                            cx.notify();
                        });
                    },
                )
                .aria_expanded(show_blockers),
            ),
        );
        if show_blockers {
            if blockers.is_empty() {
                roster = roster.child(
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(palette.secondary_ink))
                        .child(team::NO_BLOCKERS),
                );
            }
            for child in blockers {
                roster = roster.child(
                    desk::sheet_card(palette)
                        .gap_2()
                        .p_4()
                        .border_color(rgb(palette.warning_graphic))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_size(px(13.))
                                .text_color(rgb(palette.ink))
                                .child(safe_text(team::agent(child)))
                                .child(
                                    div()
                                        .ml_auto()
                                        .text_size(px(crate::presentation::tokens::LABEL.size))
                                        .text_color(rgb(palette.warning_ink))
                                        .child(team::state_label(&child.status)),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(rgb(palette.secondary_ink))
                                .child(safe_text(team::blocker_text(child))),
                        )
                        .child(inspect(
                            "team-blocker",
                            child,
                            false,
                            &selection,
                            &data,
                            palette,
                        )),
                );
            }
        }
        if data.children.is_empty() {
            roster = roster.child(
                div()
                    .text_size(px(14.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(team::EMPTY),
            );
        } else if state.view.layout == team::Layout::Table {
            let mut header = div()
                .debug_selector(|| "team-table-columns".into())
                .flex()
                .items_center()
                .gap_3()
                .px_4()
                .py_2()
                .child(column(AGENT_WIDTH).child(desk::stat_label("Agent", palette)));
            for (key, label) in team::COLUMNS {
                header = header.child(
                    column_cell(key)
                        .debug_selector(move || format!("team-col-{key}"))
                        .child(desk::stat_label(label, palette)),
                );
            }
            let mut table = desk::sheet_card(palette)
                .overflow_hidden()
                .child(header.child(div().w(px(ACTION_WIDTH)).flex_none()));
            for (index, child) in team::children(&data).enumerate() {
                let current = selected == Some(child);
                let row = team::row(child, now);
                let id = child.session_id.clone();
                let cell = |key: &'static str, text: &str, mono: bool| {
                    let id = id.clone();
                    column_cell(key)
                        .debug_selector(move || format!("team-cell-{key}-{id}"))
                        .child(line(text, mono, palette))
                };
                let entry = gpui::ElementId::NamedInteger(
                    format!("team-enter-{}-{id}", data.session_id).into(),
                    index as u64,
                );
                table = table.child(crate::gpui_host::motion::row_in(
                    div()
                        .debug_selector({
                            let id = id.clone();
                            move || format!("team-child-{id}")
                        })
                        .flex()
                        .items_center()
                        .gap_3()
                        .pl(px(if current { 13. } else { 16. }))
                        .pr_4()
                        .py_2()
                        .border_t_1()
                        .border_color(rgb(palette.divider))
                        .hover(move |row| row.bg(rgb(palette.hover)))
                        .when(current, |row| {
                            row.bg(rgb(palette.current))
                                .border_l(px(3.))
                                .border_color(rgb(palette.accent_graphic))
                        })
                        .child(column(AGENT_WIDTH).child(inspect(
                            "team-row", child, current, &selection, &data, palette,
                        )))
                        .child(cell("assignment", &row.assignment, false))
                        .child(cell("model", &row.model, true).when_some(
                            row.effort,
                            |cell, effort| {
                                cell.child(
                                    line(&effort, true, palette)
                                        .text_color(rgb(palette.tertiary_ink)),
                                )
                            },
                        ))
                        .child(cell("elapsed", &row.elapsed, true))
                        .child(cell(
                            "tokens",
                            row.tokens.as_deref().unwrap_or_default(),
                            true,
                        ))
                        .child(
                            open_child(
                                "team-row-open",
                                "Open",
                                child,
                                &data,
                                actionable_revision,
                                &self.submit,
                                palette,
                            )
                            .w(px(ACTION_WIDTH))
                            .flex_none(),
                        ),
                    entry,
                    index,
                ));
            }
            roster = roster
                .child(desk::stat_label(
                    &format!(
                        "DIRECT CHILDREN · {}",
                        team::count(data.children.len() as u64)
                    ),
                    palette,
                ))
                .child(
                    div()
                        .debug_selector(|| "team-children".into())
                        .ml(px(16.))
                        .pl(px(16.))
                        .border_l_1()
                        .border_color(rgb(palette.divider))
                        .child(table),
                );
        } else {
            let mut grid = div().flex().flex_wrap().gap_3();
            for child in team::children(&data) {
                let current = selected == Some(child);
                let row = team::row(child, now);
                let elapsed = match &row.tokens {
                    Some(tokens) => format!("{} · {tokens}", row.elapsed),
                    None => row.elapsed.clone(),
                };
                grid = grid.child(
                    desk::sheet_card(palette)
                        .w(px(260.))
                        .max_w_full()
                        .gap_2()
                        .p_4()
                        .when(current, |card| {
                            card.bg(rgb(palette.current))
                                .border_l(px(3.))
                                .border_color(rgb(palette.accent_graphic))
                        })
                        .child(inspect(
                            "team-card",
                            child,
                            current,
                            &selection,
                            &data,
                            palette,
                        ))
                        .child(line(&row.assignment, false, palette))
                        .child(line(&row.model, true, palette))
                        .when_some(row.effort, |card, effort| {
                            card.child(line(&effort, true, palette))
                        })
                        .child(line(&elapsed, true, palette))
                        .child(open_child(
                            "team-card-open",
                            "Open",
                            child,
                            &data,
                            actionable_revision,
                            &self.submit,
                            palette,
                        )),
                );
            }
            roster = roster.child(grid);
        }
        if data.paging == Read::Loading {
            roster = roster.child(
                div()
                    .id("team-paging-progress")
                    .role(Role::Status)
                    .text_size(px(crate::presentation::tokens::LABEL.size))
                    .text_color(rgb(palette.secondary_ink))
                    .child("Reading more subagents…"),
            );
        } else if let Some(cursor) = &data.next {
            if let Some(revision) = actionable_revision {
                let page = Intent::MoreTeam {
                    revision,
                    master_id: data.session_id.clone(),
                    cursor: cursor.clone(),
                };
                let submit = self.submit.clone();
                roster = roster.child(div().flex().child(desk::pill(
                    "team-more".into(),
                    "Load more subagents",
                    Tone::Quiet,
                    32.,
                    palette,
                    Rc::new(move || submit(page.clone())),
                )));
            } else {
                roster = roster.child(
                    super::disabled_button(
                        "team-more".into(),
                        "Load more subagents",
                        "Load more subagents".into(),
                    )
                    .text_color(rgb(palette.secondary_ink)),
                );
            }
        }
        if let Read::Failed(error) = &data.paging {
            roster = roster.child(
                div()
                    .id("team-paging-error")
                    .role(Role::Alert)
                    .text_color(rgb(palette.danger_ink))
                    .child(safe_text(error)),
            );
        }
        if let Some(error) = &data.costs_error {
            roster = roster.child(
                div()
                    .id("team-costs-error")
                    .role(Role::Status)
                    .text_size(px(12.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(format!(
                        "Child token costs could not be read. {}",
                        safe_text(error)
                    )),
            );
        }
        if !data.shells.is_empty() {
            roster = roster.child(desk::stat_label("Session shells", palette));
            for shell in &data.shells {
                let owner = safe_text(&shell.owner_session_id);
                let location = safe_text(&shell.directory);
                let status = safe_text(&shell.status);
                roster = roster.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .font_family(MONO)
                                .text_size(px(12.))
                                .text_color(rgb(palette.secondary_ink))
                                .child(format!(
                                    "{} · {status} · {owner} · {location}",
                                    safe_text(&shell.id)
                                )),
                        )
                        .children(control(
                            format!("team-kill-shell-{}", shell.id),
                            "Kill shell",
                            Target::Shell(shell.id.clone()),
                            &data,
                            actionable_revision,
                            &self.state,
                            &self.submit,
                            palette,
                        )),
                );
            }
        }
        if data.unattributed_shells > 0 {
            roster = roster.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(format!(
                        "{} shells do not report an owning Session.",
                        team::count(data.unattributed_shells as u64)
                    )),
            );
        }
        let mut inspector = col()
            .id("team-inspector")
            .debug_selector(|| "team-inspector".into())
            .role(Role::Group)
            .aria_label("Selected child")
            .gap_3()
            .px(px(24.))
            .py(px(20.))
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(palette.divider))
            .bg(rgb(palette.chrome))
            .shadow(desk::raised(palette))
            .when(wide, |pane| {
                pane.w(px(320.))
                    .flex_none()
                    .self_start()
                    .max_h_full()
                    .overflow_y_scroll()
            });
        if let Some(child) = selected {
            let id = child.session_id.clone();
            inspector = inspector.child(
                div()
                    .debug_selector(|| format!("team-selected-{id}"))
                    .text_size(px(crate::presentation::tokens::LABEL.size))
                    .text_color(rgb(palette.tertiary_ink))
                    .child("SELECTED CHILD"),
            );
            for (label, value) in team::detail(master_title.as_deref(), child, now) {
                inspector = inspector.child(
                    col()
                        .gap_0p5()
                        .child(desk::stat_label(label, palette))
                        .child(
                            div()
                                .text_size(px(13.))
                                .line_height(px(20.))
                                .text_color(rgb(palette.ink))
                                .child(safe_text(&value)),
                        ),
                );
            }
            if let Some(revision) = actionable_revision
                && let Some(open) = self.open_request
                && !crate::view::child_answer_blocked(&self.state)
                && let Some(question) = crate::view::visible(&self.state.chat.requests, Some(revision))
                    .and_then(|items| items.iter().find(|item| {
                        item.owner_session_id == child.session_id &&
                        matches!(&item.kind, ui::RequestKind::ChildQuestion { parent_id } if parent_id == &data.session_id)
                    }))
            {
                let key = RequestKey::new(revision, question);
                inspector = inspector.child(div().flex().child(desk::pill(
                    format!("team-answer-{}", child.session_id),
                    "Answer",
                    Tone::Quiet,
                    32.,
                    palette,
                    Rc::new(move || open(key.clone())),
                )));
            }
            inspector = inspector.children(control(
                format!("team-cancel-{}", child.session_id),
                "Cancel subagent",
                Target::Subagent(child.session_id.clone()),
                &data,
                actionable_revision,
                &self.state,
                &self.submit,
                palette,
            ));
            inspector = inspector.child(open_child(
                "team-open-selected",
                team::OPEN_CHILD,
                child,
                &data,
                actionable_revision,
                &self.submit,
                palette,
            ));
        } else {
            inspector = inspector.child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(team::NO_SELECTION),
            );
        }
        let body = div()
            .id("team-content")
            .debug_selector(|| "team-content".into())
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .gap_4();
        let body = if wide {
            body.child(
                roster
                    .min_h_0()
                    .overflow_y_scroll()
                    .when(state.view.layout == team::Layout::Grid, |rail| {
                        rail.flex_none().w(px(292.)).p_2().bg(rgb(palette.chrome))
                    })
                    .when(state.view.layout == team::Layout::Table, |rail| {
                        rail.flex_1()
                    }),
            )
        } else {
            body.flex_col()
                .overflow_y_scroll()
                .child(roster.flex_none())
        };
        root.child(if wide && state.view.layout == team::Layout::Grid {
            body.child(
                inspector
                    .flex_1()
                    .min_w_0()
                    .w_auto()
                    .self_stretch()
                    .bg(rgb(palette.sheet)),
            )
        } else {
            body.child(inspector)
        })
    }
}

const AGENT_WIDTH: f32 = 168.;
const ACTION_WIDTH: f32 = 64.;

fn column(width: f32) -> Div {
    div().flex_none().w(px(width)).min_w_0()
}

fn column_cell(key: &str) -> Div {
    match key {
        "assignment" => div().flex_1().min_w_0(),
        "model" => column(220.),
        "elapsed" => column(96.),
        _ => column(104.),
    }
}

fn line(text: &str, mono: bool, palette: ShellPalette) -> Div {
    desk::tabular(div())
        .min_w_0()
        .truncate()
        .text_size(px(if mono { 12. } else { 13. }))
        .line_height(px(18.))
        .when(mono, |cell| cell.font_family(MONO))
        .text_color(rgb(if mono {
            palette.secondary_ink
        } else {
            palette.ink
        }))
        .child(safe_text(text))
}

fn inspect(
    prefix: &str,
    child: &ui::TeamChild,
    selected: bool,
    selection: &Entity<Selection>,
    data: &Arc<Team>,
    palette: ShellPalette,
) -> Stateful<Div> {
    let id = child.session_id.clone();
    let selection = selection.clone();
    let data = data.clone();
    let name = safe_text(team::agent(child));
    let status = team::state_label(&child.status);

    super::action_button_with_context(
        format!("{prefix}-{id}"),
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap_1()
            .child(
                div()
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.ink))
                    .child(name.clone()),
            )
            .child({
                let id = child.session_id.clone();
                desk::status_chip(
                    &id,
                    &status.to_lowercase(),
                    state_status(&child.status),
                    palette,
                )
                .debug_selector(move || format!("team-chip-{id}"))
            }),
        format!(
            "Inspect {}: {}",
            safe_text(team::agent(child)),
            safe_text(&child.title)
        ),
        Some(selected),
        Rc::new(move |cx| {
            selection.update(cx, |state, cx| {
                if state.view.select(&data, &id) {
                    cx.notify();
                }
            });
        }),
    )
    .debug_selector(|| format!("{prefix}-{}", child.session_id))
    .p_0()
    .bg(gpui::transparent_black())
    .shadow(Vec::new())
    .font_weight(FontWeight::NORMAL)
}

#[allow(clippy::too_many_arguments)]
fn control(
    id: String,
    text: &str,
    target: Target,
    team: &Team,
    revision: Option<u64>,
    state: &ui::State,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
) -> Option<Div> {
    let note = revision.and_then(|revision| state.team_controls.label(team, revision, &target));
    let action = revision
        .filter(|revision| state.team_controls.can_request(team, *revision, &target))
        .map(|revision| {
            let submit = submit.clone();
            let intent = Intent::TeamControl {
                revision,
                master_id: team.session_id.clone(),
                target,
            };
            button(id, text, text.to_owned(), None, palette, move |_| {
                submit(intent.clone())
            })
        });
    (note.is_some() || action.is_some()).then(|| {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .children(action)
            .children(note.map(|note| {
                div()
                    .text_size(px(12.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(safe_text(&note))
            }))
    })
}

fn open_child(
    id: &str,
    text: &str,
    child: &ui::TeamChild,
    team: &Team,
    revision: Option<u64>,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
) -> Stateful<Div> {
    let session_id = child.session_id.clone();
    let button_id = if id == "team-open-selected" {
        id.into()
    } else {
        format!("{id}-{session_id}")
    };
    let label = format!("{text}: {}", safe_text(&child.title));
    if let Some(revision) = revision {
        let submit = submit.clone();
        let intent = team::open_child(team, revision, child);
        button(button_id, text, label, None, palette, move |_| {
            submit(intent.clone())
        })
    } else {
        super::disabled_button(button_id, text, label)
            .h(px(32.))
            .text_color(rgb(palette.secondary_ink))
    }
}

fn button(
    id: String,
    text: &str,
    label: String,
    pressed: Option<bool>,
    palette: ShellPalette,
    activate: impl Fn(&mut App) + 'static,
) -> Stateful<Div> {
    super::action_button_with_context(
        id.clone(),
        text.to_owned(),
        label,
        pressed,
        Rc::new(activate),
    )
    .debug_selector(|| id)
    .flex()
    .items_center()
    .justify_center()
    .h(px(32.))
    .px_2()
    .py_0()
    .rounded(px(6.))
    .text_size(px(13.))
    .font_weight(FontWeight::SEMIBOLD)
    .text_color(rgb(palette.current_ink))
    .hover(move |style| crate::gpui_host::shell::raise(style, palette))
}
