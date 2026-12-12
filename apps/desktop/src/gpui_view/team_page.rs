use super::*;
use crate::{team, ui::Team, view::safe_text};
use gpui::{Entity, FontWeight, WindowAppearance, px};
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
    pub(super) width: gpui::Pixels,
    pub(super) open_request: Option<Rc<dyn Fn(RequestKey)>>,
}

impl RenderOnce for Page {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let col = || div().flex().flex_col().min_w_0().gap_2();
        let wide = self.width >= px(820.);
        let palette = match window.appearance() {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => {
                (0x111611, 0x818e7b, 0x303b2e)
            }
            _ => (0xf3eee1, 0x777664, 0xded4c1),
        };
        let mut root = col()
            .id("team-view")
            .role(Role::Group)
            .aria_label(team::TITLE)
            .flex_1()
            .min_h_0();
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
        let heading = div()
            .text_lg()
            .font_weight(FontWeight::SEMIBOLD)
            .child(team::TITLE);
        let mut controls = div().flex().flex_wrap().gap_1().items_center();
        let selection = display_source.map(|id| {
            window.use_keyed_state(SharedString::from(format!("team-{id}")), cx, |_, _| {
                Selection::default()
            })
        });
        if let Some(selection) = &selection {
            for layout in team::Layout::ALL {
                let select = selection.clone();
                let label = layout.label();
                controls = controls.child(button(
                    format!("team-layout-{}", label.to_lowercase()),
                    label,
                    label.into(),
                    Some(selection.read(cx).view.layout == layout),
                    move |cx| {
                        select.update(cx, |state, cx| {
                            state.view.layout = layout;
                            cx.notify();
                        });
                    },
                ));
            }
            if self.state.connection.revision().is_some() {
                let refresh = self.submit.clone();
                controls = controls.child(button(
                    "team-refresh".into(),
                    "Refresh Team",
                    "Refresh Team".into(),
                    None,
                    move |_| refresh(Intent::Refresh),
                ));
            } else {
                controls = controls.child(super::disabled_button(
                    "team-refresh".into(),
                    "Refresh Team",
                    "Refresh Team".into(),
                ));
            }
        }
        root = root.child(
            col()
                .flex_none()
                .child(heading)
                .child(team::summary(data))
                .child(controls),
        );
        let (Some(_), Some(selection), Some(data)) = (display_source, selection, data) else {
            let (label, role) = match (&self.state.team, display_source) {
                (_, None) => ("Open a Session to see its Team.".into(), Role::Status),
                (Read::Loading, _) => ("Reading direct subagents…".into(), Role::Status),
                (Read::Failed(error), _) => (safe_text(error), Role::Alert),
                _ => ("Team activity unavailable.".into(), Role::Status),
            };
            return root.child(div().id("team-read-status").role(role).child(label));
        };

        let data = Arc::new(data.clone());
        let state = selection.read(cx);
        let selected = state.view.selected(&data);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as u64);
        let mut roster = col()
            .id("team-roster")
            .debug_selector(|| "team-roster".into())
            .role(Role::Group)
            .aria_label("Direct subagents");
        let blockers = team::blockers(&data);
        let show_blockers = state.blockers;
        let toggle = selection.clone();
        let label = format!(
            "Blockers & Escalations · {}",
            team::count(blockers.len() as u64)
        );
        roster = roster.child(
            button(
                "team-blockers".into(),
                &label,
                label.clone(),
                None,
                move |cx| {
                    toggle.update(cx, |state, cx| {
                        state.blockers = !state.blockers;
                        cx.notify();
                    });
                },
            )
            .aria_expanded(show_blockers),
        );
        if show_blockers {
            if blockers.is_empty() {
                roster = roster.child(team::NO_BLOCKERS);
            }
            for child in blockers {
                roster = roster.child(
                    col()
                        .child(format!(
                            "{} · {}",
                            safe_text(team::agent(child)),
                            team::state_label(&child.status)
                        ))
                        .child(safe_text(team::blocker_text(child)))
                        .child(inspect("team-blocker", child, false, &selection, &data)),
                );
            }
        }
        if data.children.is_empty() {
            roster = roster.child(team::EMPTY);
        } else if state.view.layout == team::Layout::Table {
            let mut header = div()
                .debug_selector(|| "team-table-columns".into())
                .flex()
                .gap_2()
                .font_weight(FontWeight::SEMIBOLD);
            for label in team::COLUMNS.iter().take(4) {
                header = header.child(div().flex_1().min_w_0().child(*label));
            }
            roster = roster.child(header.child(div().w(px(70.)).child(team::COLUMNS[4])));
            for child in team::children(&data) {
                let current = selected == Some(child);
                let [_, assignment, model, elapsed] = team::row(child, now);
                roster = roster.child(
                    div()
                        .flex()
                        .items_start()
                        .gap_2()
                        .p_1()
                        .rounded_sm()
                        .when(current, |row| row.bg(rgb(palette.2)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(inspect("team-row", child, current, &selection, &data)),
                        )
                        .child(div().flex_1().min_w_0().child(safe_text(&assignment)))
                        .child(div().flex_1().min_w_0().child(safe_text(&model)))
                        .child(div().flex_1().min_w_0().child(elapsed))
                        .child(
                            open_child(
                                "team-row-open",
                                "Open",
                                child,
                                &data,
                                actionable_revision,
                                &self.submit,
                            )
                            .w(px(70.)),
                        ),
                );
            }
        } else {
            let mut grid = div().flex().flex_wrap().gap_2();
            for child in team::children(&data) {
                let current = selected == Some(child);
                let [_, assignment, model, elapsed] = team::row(child, now);
                grid = grid.child(
                    col()
                        .w(px(236.))
                        .max_w_full()
                        .p_2()
                        .rounded_md()
                        .bg(rgb(palette.0))
                        .when(current, |row| row.bg(rgb(palette.2)))
                        .child(inspect("team-card", child, current, &selection, &data))
                        .child(safe_text(&assignment))
                        .child(safe_text(&model))
                        .child(elapsed)
                        .child(open_child(
                            "team-card-open",
                            "Open",
                            child,
                            &data,
                            actionable_revision,
                            &self.submit,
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
                roster = roster.child(button(
                    "team-more".into(),
                    "Load more subagents",
                    "Load more subagents".into(),
                    None,
                    move |_| submit(page.clone()),
                ));
            } else {
                roster = roster.child(super::disabled_button(
                    "team-more".into(),
                    "Load more subagents",
                    "Load more subagents".into(),
                ));
            }
        }
        if let Read::Failed(error) = &data.paging {
            roster = roster.child(
                div()
                    .id("team-paging-error")
                    .role(Role::Alert)
                    .child(safe_text(error)),
            );
        }
        if let Some(error) = &data.costs_error {
            roster = roster.child(
                div()
                    .id("team-costs-error")
                    .role(Role::Status)
                    .child(format!(
                        "Child token costs could not be read. {}",
                        safe_text(error)
                    )),
            );
        }
        if !data.shells.is_empty() {
            roster = roster.child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Session shells"),
            );
            for shell in &data.shells {
                let owner = safe_text(&shell.owner_session_id);
                let location = safe_text(&shell.directory);
                let status = safe_text(&shell.status);
                roster = roster.child(format!(
                    "{} · {status} · {owner} · {location}",
                    safe_text(&shell.id)
                ));
            }
        }
        if data.unattributed_shells > 0 {
            roster = roster.child(format!(
                "{} shells do not report an owning Session.",
                team::count(data.unattributed_shells as u64)
            ));
        }
        let mut inspector = col()
            .id("team-inspector")
            .debug_selector(|| "team-inspector".into())
            .role(Role::Group)
            .aria_label("Selected child")
            .border_color(rgb(palette.1))
            .p_2()
            .when(wide, |pane| {
                pane.w(px(280.))
                    .flex_none()
                    .border_l_1()
                    .overflow_y_scroll()
            })
            .when(!wide, |pane| pane.border_t_1());
        if let Some(child) = selected {
            let id = child.session_id.clone();
            inspector = inspector.child(
                div()
                    .debug_selector(|| format!("team-selected-{id}"))
                    .child("Selected child"),
            );
            for (label, value) in team::detail(&data, child, now) {
                inspector = inspector.child(
                    col()
                        .gap_0()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
                        .child(safe_text(&value)),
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
                inspector = inspector.child(action_button(
                    format!("team-answer-{}", child.session_id),
                    "Answer".into(),
                    format!("Answer {}", safe_text(&child.title)),
                    None,
                    Rc::new(move || open(key.clone())),
                ));
            }
            inspector = inspector.child(open_child(
                "team-open-selected",
                team::OPEN_CHILD,
                child,
                &data,
                actionable_revision,
                &self.submit,
            ));
        } else {
            inspector = inspector.child(team::NO_SELECTION);
        }
        let body = div()
            .id("team-content")
            .debug_selector(|| "team-content".into())
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .gap_3();
        let body = if wide {
            body.child(roster.flex_1().min_h_0().overflow_y_scroll())
        } else {
            body.flex_col()
                .overflow_y_scroll()
                .child(roster.flex_none())
        };
        root.child(body.child(inspector))
    }
}

fn inspect(
    prefix: &str,
    child: &ui::TeamChild,
    selected: bool,
    selection: &Entity<Selection>,
    data: &Arc<Team>,
) -> Stateful<Div> {
    let id = child.session_id.clone();
    let selection = selection.clone();
    let data = data.clone();
    button(
        format!("{prefix}-{id}"),
        &format!(
            "{} · {}",
            safe_text(team::agent(child)),
            team::state_label(&child.status)
        ),
        format!(
            "Inspect {}: {}",
            safe_text(team::agent(child)),
            safe_text(&child.title)
        ),
        Some(selected),
        move |cx| {
            selection.update(cx, |state, cx| {
                if state.view.select(&data, &id) {
                    cx.notify();
                }
            });
        },
    )
}

fn open_child(
    id: &str,
    text: &str,
    child: &ui::TeamChild,
    team: &Team,
    revision: Option<u64>,
    submit: &Rc<dyn Fn(Intent)>,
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
        button(button_id, text, label, None, move |_| {
            submit(intent.clone())
        })
    } else {
        super::disabled_button(button_id, text, label)
    }
}

fn button(
    id: String,
    text: &str,
    label: String,
    pressed: Option<bool>,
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
}
