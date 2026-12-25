use std::rc::Rc;

use gpui::{
    AnyElement, Div, Entity, FontWeight, canvas, div, linear_color_stop, linear_gradient,
    prelude::*, px, rgb,
};

use super::members_v3::Adding;
use super::{ProjectScreenTarget, SwarmLane, entries_section, swarm_lane_for_state};
use crate::gpui_host::atelier::empty::paint_mountains;
use crate::gpui_host::icons::{self, Icon};
use crate::gpui_view::desk::{self, Tone};
use crate::presentation::ShellPalette;
use crate::ui::{self, Intent, Read};

pub(super) struct Subpage<'a> {
    pub state: &'a ui::State,
    pub project: &'a ui::ProjectGroup,
    pub revision: u64,
    pub change: Option<u64>,
    pub active_target: &'a Entity<Option<ProjectScreenTarget>>,
    pub submit: &'a Rc<dyn Fn(Intent)>,
    pub palette: ShellPalette,
    pub adding: Entity<Option<Adding>>,
    pub add_panel: Option<AnyElement>,
    pub inbox_open: Entity<bool>,
    pub show_inbox: bool,
    pub settings_panel: Option<AnyElement>,
}

pub(super) fn covers(target: Option<ProjectScreenTarget>) -> bool {
    matches!(
        target,
        Some(
            ProjectScreenTarget::Home
                | ProjectScreenTarget::Members
                | ProjectScreenTarget::Settings
                | ProjectScreenTarget::SwarmBoard
        )
    )
}

impl Subpage<'_> {
    pub(super) fn render(mut self, target: ProjectScreenTarget) -> Div {
        let add_panel = self.add_panel.take();
        let settings_panel = self.settings_panel.take();
        let page = div().flex().flex_col().gap(px(16.)).w_full().min_w_0();
        match target {
            ProjectScreenTarget::Members => self.members(page, add_panel),
            ProjectScreenTarget::Settings => page.children(settings_panel),
            ProjectScreenTarget::SwarmBoard => self.board(page),
            _ => self.home(page),
        }
    }

    fn home(&self, page: Div) -> Div {
        let palette = self.palette;
        let project = self.project;
        let outcome = project
            .outcome
            .as_deref()
            .filter(|outcome| !outcome.trim().is_empty())
            .map_or_else(|| "Outcome not reported".to_owned(), crate::view::safe_text);
        let projection = self.state.project_home.display(project);
        let brief = projection.and_then(|read| read.brief.value.as_ref());
        let inbox = projection.and_then(|read| read.inbox.value.as_ref());
        let fresh =
            projection.is_some_and(|read| !read.refreshing && read.target.matches(self.state));
        let next = if inbox.is_some_and(|entries| !entries.is_empty()) {
            "Review pending requests in the inbox."
        } else {
            brief.map_or("not reported", |brief| brief.next.as_str())
        };
        let next = format!("Next \u{b7} {}", crate::view::safe_text(next));
        let decisions = brief.and_then(|brief| {
            brief
                .sections
                .iter()
                .find(|section| section.title == "Recorded decisions")
        });
        let decisions = entries_section(
            project,
            "decisions",
            "Recorded decisions",
            decisions.map(|section| section.entries.as_slice()),
            if brief.is_some() {
                "None reported."
            } else {
                "Brief not read yet"
            },
            (fresh && projection.is_some_and(|read| read.brief.error.is_none()))
                .then_some(self.revision),
            self.submit,
            palette,
        );
        let requests = entries_section(
            project,
            "inbox",
            "Inbox",
            inbox.map(Vec::as_slice),
            if inbox.is_some() {
                "No pending requests reported."
            } else {
                "Inbox not read yet"
            },
            (fresh && projection.is_some_and(|read| read.inbox.error.is_none()))
                .then_some(self.revision),
            self.submit,
            palette,
        );
        if self.show_inbox {
            return page.child(requests).child(row().child(self.inbox(
                "project-v3-inbox-back",
                "Project Home",
                false,
            )));
        }
        let tasks = self.tasks();
        let blocked: Vec<_> = tasks
            .into_iter()
            .flatten()
            .filter(|task| swarm_lane_for_state(&task.state) == SwarmLane::NeedsInput)
            .collect();
        let finished: Vec<_> = tasks
            .into_iter()
            .flatten()
            .filter(|task| swarm_lane_for_state(&task.state) == SwarmLane::Finished)
            .collect();
        let priorities = match tasks {
            None => vec![line("Board not read yet".to_owned(), palette)],
            Some(_) if blocked.is_empty() => vec![line("Nothing is blocked".to_owned(), palette)],
            Some(_) => blocked
                .iter()
                .map(|task| line(crate::view::safe_text(&task.title), palette))
                .collect(),
        };
        let results = match tasks {
            None => vec![line("Board not read yet".to_owned(), palette)],
            Some(_) if finished.is_empty() => {
                vec![line("No finished task is reported".to_owned(), palette)]
            }
            Some(_) => finished
                .iter()
                .map(|task| line(crate::view::safe_text(&task.title), palette))
                .collect(),
        };
        let mut clear = rgb(palette.recess);
        clear.a = 0.;
        page.child(
            card(palette)
                .debug_selector(|| "project-v3-outcome".into())
                .relative()
                .overflow_hidden()
                .min_h(px(152.))
                .justify_center()
                .child(
                    div()
                        .debug_selector(|| "project-v3-banner-art".into())
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right_0()
                        .w(px(440.))
                        .child(
                            canvas(
                                |_, _, _| (),
                                move |bounds, (), window, _| {
                                    paint_mountains(window, bounds, palette)
                                },
                            )
                            .size_full(),
                        )
                        .child(div().absolute().inset_0().bg(linear_gradient(
                            90.,
                            linear_color_stop(rgb(palette.recess), 0.),
                            linear_color_stop(clear, 0.5),
                        ))),
                )
                .child(caps(
                    format!("{} \u{b7} OUTCOME", crate::view::safe_text(&project.name)),
                    palette,
                ))
                .child(
                    div()
                        .text_size(px(28.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(palette.ink))
                        .child(outcome),
                )
                .child(note(next, palette)),
        )
        .child(
            row()
                .child(self.session(
                    "project-v3-master",
                    "Open Master",
                    Tone::Primary,
                    &project.master.session_id,
                ))
                .child(self.inbox("project-v3-inbox", "Inbox", true))
                .child(self.go(
                    "project-v3-members",
                    "Members",
                    ProjectScreenTarget::Members,
                ))
                .child(self.go(
                    "project-v3-settings",
                    "Settings",
                    ProjectScreenTarget::Settings,
                )),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(14.))
                .child(
                    card(palette)
                        .flex_1()
                        .min_w(px(260.))
                        .child(title("Priorities & blocks", palette))
                        .children(priorities)
                        .child(self.go(
                            "project-v3-board",
                            "Open board",
                            ProjectScreenTarget::SwarmBoard,
                        )),
                )
                .child(
                    card(palette)
                        .flex_1()
                        .min_w(px(260.))
                        .child(title("Responsibilities", palette))
                        .children(project.members.iter().enumerate().map(|(index, member)| {
                            person(member, "Member", palette).child(self.session(
                                &format!("project-v3-responsibility-{index}"),
                                "Open",
                                Tone::Quiet,
                                &member.session_id,
                            ))
                        }))
                        .when(project.members.is_empty(), |card| {
                            card.child(line("No members".to_owned(), palette))
                        }),
                ),
        )
        .child(title("Verified results", palette))
        .children(results)
        .child(decisions)
    }

    fn members(&self, page: Div, add_panel: Option<AnyElement>) -> Div {
        let palette = self.palette;
        let project = self.project;
        page.child(
            person(&project.master, "Master", palette).child(self.session(
                "project-v3-open-master",
                "Open",
                Tone::Quiet,
                &project.master.session_id,
            )),
        )
        .children(project.members.iter().enumerate().map(|(index, member)| {
            let send = self.submit.clone();
            let change = self.change;
            let project_id = project.id.clone();
            let session_id = member.session_id.clone();
            let id = format!("project-v3-detach-{index}");
            let detach = match change {
                Some(revision) => desk::pill(
                    id,
                    "Detach",
                    Tone::Quiet,
                    32.,
                    palette,
                    Rc::new(move || {
                        send(Intent::ChangeMember {
                            revision,
                            change: ui::MemberChange::Detach {
                                project: project_id.clone(),
                                session_id: session_id.clone(),
                            },
                        });
                    }),
                ),
                None => {
                    crate::gpui_view::disabled_button(id, "Detach", "Detach".into()).opacity(0.55)
                }
            };
            person(member, "Member", palette)
                .child(self.session(
                    &format!("project-v3-open-{index}"),
                    "Open",
                    Tone::Quiet,
                    &member.session_id,
                ))
                .child(detach)
        }))
        .child(
            row()
                .child(self.add(
                    "project-v3-add",
                    "+ Add existing",
                    Tone::Primary,
                    Adding::Existing,
                ))
                .child(self.add(
                    "project-v3-new-member",
                    "New member",
                    Tone::Quiet,
                    Adding::New,
                ))
                .child(self.go("project-v3-home", "Project Home", ProjectScreenTarget::Home)),
        )
        .children(add_panel)
    }

    fn board(&self, page: Div) -> Div {
        let palette = self.palette;
        let Some(tasks) = self.tasks() else {
            return page.child(line("The board is not loaded".to_owned(), palette));
        };
        let lanes = SwarmLane::ALL.map(|lane| {
            let cards: Vec<_> = tasks
                .iter()
                .filter(|task| swarm_lane_for_state(&task.state) == lane)
                .collect();
            card(palette)
                .flex_1()
                .min_w(px(180.))
                .debug_selector(move || format!("project-v3-lane-{}", lane.key()))
                .child(line(
                    format!("{} \u{b7} {}", lane.label(), cards.len()),
                    palette,
                ))
                .children(cards.into_iter().map(|task| {
                    div()
                        .p(px(12.))
                        .rounded(px(10.))
                        .bg(rgb(palette.canvas))
                        .child(line(crate::view::safe_text(&task.title), palette))
                        .child(note(owner_name(self.project, &task.owner_id), palette))
                }))
        });
        page.child(
            div()
                .flex()
                .flex_wrap()
                .items_start()
                .gap(px(12.))
                .children(lanes),
        )
        .child(title("Owners", palette))
        .children(
            self.project
                .members
                .iter()
                .enumerate()
                .map(|(index, member)| {
                    person(member, "Member", palette).child(self.session(
                        &format!("project-v3-owner-{index}"),
                        "Open",
                        Tone::Quiet,
                        &member.session_id,
                    ))
                }),
        )
    }

    fn tasks(&self) -> Option<&[ui::ProjectBoardTask]> {
        let board = self.state.project_board.as_ref()?;
        let current = board.target.revision == self.revision
            && board.target.group_id == self.project.id
            && board.target.group_revision == self.project.revision;
        match &board.read {
            Read::Ready(board) if current => Some(&board.tasks),
            _ => None,
        }
    }

    fn inbox(&self, id: &str, label: &str, open: bool) -> gpui::Stateful<Div> {
        let inbox = self.inbox_open.clone();
        desk::pill_with_context(
            id.to_owned(),
            label,
            Tone::Quiet,
            32.,
            self.palette,
            Rc::new(move |cx| {
                inbox.update(cx, |slot, cx| {
                    *slot = open;
                    cx.notify();
                })
            }),
        )
    }

    fn add(&self, id: &str, label: &str, tone: Tone, which: Adding) -> gpui::Stateful<Div> {
        let adding = self.adding.clone();
        desk::pill_with_context(
            id.to_owned(),
            label,
            tone,
            32.,
            self.palette,
            Rc::new(move |cx| {
                adding.update(cx, |slot, cx| {
                    *slot = (*slot != Some(which)).then_some(which);
                    cx.notify();
                })
            }),
        )
    }

    fn session(&self, id: &str, label: &str, tone: Tone, session_id: &str) -> gpui::Stateful<Div> {
        let send = self.submit.clone();
        let revision = self.revision;
        let session_id = session_id.to_owned();
        desk::pill(
            id.to_owned(),
            label,
            tone,
            32.,
            self.palette,
            Rc::new(move || {
                send(Intent::SelectSession {
                    revision,
                    session_id: session_id.clone(),
                })
            }),
        )
    }

    fn go(&self, id: &str, label: &str, target: ProjectScreenTarget) -> gpui::Stateful<Div> {
        let active = self.active_target.clone();
        desk::pill_with_context(
            id.to_owned(),
            label,
            Tone::Quiet,
            32.,
            self.palette,
            Rc::new(move |cx| {
                active.update(cx, |slot, cx| {
                    *slot = Some(target);
                    cx.notify();
                })
            }),
        )
    }
}

fn row() -> Div {
    div().flex().flex_wrap().items_center().gap(px(10.))
}

fn card(palette: ShellPalette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .p(px(20.))
        .rounded(px(16.))
        .border_1()
        .border_color(rgb(palette.divider))
        .bg(rgb(palette.sheet))
}

fn caps(text: String, palette: ShellPalette) -> Div {
    div()
        .text_size(px(12.))
        .text_color(rgb(palette.current_ink))
        .child(text.to_uppercase())
}

fn title(text: &'static str, palette: ShellPalette) -> Div {
    div()
        .text_size(px(18.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(palette.ink))
        .child(text)
}

fn line(text: String, palette: ShellPalette) -> Div {
    div().text_color(rgb(palette.ink)).child(text)
}

fn note(text: String, palette: ShellPalette) -> Div {
    div()
        .text_size(px(12.))
        .text_color(rgb(palette.secondary_ink))
        .child(text)
}

fn owner_name(project: &ui::ProjectGroup, owner: &str) -> String {
    std::iter::once(&project.master)
        .chain(&project.members)
        .find(|member| member.session_id == owner && !member.title.trim().is_empty())
        .map_or_else(
            || crate::view::safe_text(owner),
            |member| crate::view::safe_text(&member.title),
        )
}

fn person(member: &ui::Participant, role: &'static str, palette: ShellPalette) -> Div {
    let name = if member.title.trim().is_empty() {
        crate::view::safe_text(&member.session_id)
    } else {
        crate::view::safe_text(&member.title)
    };
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .py(px(10.))
        .border_b_1()
        .border_color(rgb(palette.divider))
        .child(icons::icon(
            if role == "Master" {
                Icon::UsersRound
            } else {
                Icon::MessagesSquare
            },
            18.,
            palette.accent_graphic,
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(line(name, palette))
                .child(note(role.to_owned(), palette)),
        )
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    struct Members {
        sent: Rc<RefCell<Vec<Intent>>>,
        screen: ProjectScreenTarget,
    }

    impl gpui::Render for Members {
        fn render(
            &mut self,
            window: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let participant = |id: &str, title: &str| ui::Participant {
                session_id: id.into(),
                title: title.into(),
                directory: "/synthetic".into(),
                state: "idle".into(),
            };
            let project = ui::ProjectGroup {
                id: "group".into(),
                name: "Synthetic".into(),
                outcome: None,
                revision: 1,
                active: true,
                master: participant("ses_master", "Master"),
                members: vec![participant("ses_member", "Member")],
            };
            let sent = self.sent.clone();
            let submit: Rc<dyn Fn(Intent)> = Rc::new(move |intent| sent.borrow_mut().push(intent));
            let target =
                window.use_keyed_state("target", cx, |_, _| Some(ProjectScreenTarget::Members));
            let inbox_open = window.use_keyed_state("inbox", cx, |_, _| false);
            let show_inbox = *inbox_open.read(cx);
            Subpage {
                state: &ui::State::default(),
                project: &project,
                revision: 3,
                change: Some(3),
                active_target: &target,
                submit: &submit,
                palette: crate::presentation::shell_palette("dark", true),
                adding: window.use_keyed_state("adding", cx, |_, _| None),
                add_panel: None,
                inbox_open,
                show_inbox,
                settings_panel: None,
            }
            .render(self.screen)
        }
    }

    #[gpui::test]
    fn project_members_screen_detaches_exactly_the_row_that_was_pressed(
        cx: &mut gpui::TestAppContext,
    ) {
        let sent = Rc::new(RefCell::new(Vec::new()));
        let observed = sent.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Members {
            sent: observed,
            screen: ProjectScreenTarget::Members,
        });
        let detach = cx.debug_bounds("project-v3-detach-0").unwrap();
        cx.simulate_click(detach.center(), Default::default());
        assert_eq!(
            *sent.borrow(),
            vec![Intent::ChangeMember {
                revision: 3,
                change: ui::MemberChange::Detach {
                    project: "group".into(),
                    session_id: "ses_member".into(),
                },
            }]
        );
    }

    #[gpui::test]
    fn project_home_inbox_opens_the_project_inbox_without_opening_the_master(
        cx: &mut gpui::TestAppContext,
    ) {
        let sent = Rc::new(RefCell::new(Vec::new()));
        let observed = sent.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Members {
            sent: observed,
            screen: ProjectScreenTarget::Home,
        });
        assert!(cx.debug_bounds("project-v3-banner-art").is_some());
        let inbox = cx.debug_bounds("project-v3-inbox").unwrap();
        cx.simulate_click(inbox.center(), Default::default());
        assert!(sent.borrow().is_empty());
        assert!(cx.debug_bounds("project-v3-inbox-back").is_some());
        assert!(cx.debug_bounds("project-v3-master").is_none());
    }
}
