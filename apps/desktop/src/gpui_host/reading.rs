use super::*;
use crate::{
    atelier::{Unit, View},
    presentation::ShellPalette,
    timeline::{Event, Row, Timeline},
};

#[derive(Clone)]
pub(super) enum Action {
    Menu,
    Left,
    Right,
    Project,
    Select(EventKey),
}

#[derive(Clone, PartialEq)]
pub(super) struct EventKey(String, Event, String, Option<usize>);
impl From<&Row> for EventKey {
    fn from(row: &Row) -> Self {
        Self(row.unit.clone(), row.event, row.key.clone(), row.artifact)
    }
}

#[derive(Default)]
pub(super) struct Panels {
    pub(super) menu: bool,
    pub(super) left: bool,
    pub(super) right: bool,
    pub(super) selection: Option<EventKey>,
}

pub(super) struct Layout {
    pub(super) left: f32,
    pub(super) center: f32,
    pub(super) right: f32,
    focus: bool,
}

impl Panels {
    pub(super) fn layout(&self, width: f32, view: View, project: bool) -> Layout {
        let left = if self.left { 248. } else { 0. };
        let right = if !self.right && !project {
            0.
        } else if view == View::Timeline && !project {
            506.
        } else if width < 1200. {
            320.
        } else {
            440.
        };
        Layout {
            left,
            right,
            center: width,
            focus: view == View::Focus,
        }
    }
    pub(super) fn selected<'a>(&self, line: &'a Timeline) -> Option<&'a Row> {
        if !self.right {
            return None;
        }
        if let Some(EventKey(unit, event, key, artifact)) = &self.selection {
            return line.rows.iter().find(|row| {
                row.unit == *unit
                    && row.event == *event
                    && row.key == *key
                    && row.artifact == *artifact
            });
        }
        line.rows
            .iter()
            .rev()
            .find(|row| row.artifact.is_some())
            .or_else(|| line.rows.iter().rev().find(|row| row.event != Event::Gate))
    }
}

fn panel_entry(panel: Div, id: &'static str) -> AnyElement {
    if !gpui_view::frame_motion() {
        return panel.into_any_element();
    }
    panel
        .with_animation(
            id,
            gpui::Animation::new(motion::QUICK).with_easing(gpui::ease_out_quint()),
            |panel, delta| panel.opacity(delta),
        )
        .into_any_element()
}

impl Layout {
    pub(super) fn render(
        &self,
        left: Option<Div>,
        center: AnyElement,
        right: Option<Div>,
    ) -> AnyElement {
        let panel = |body: Div, width: f32, start: bool| {
            let body = if !start && self.focus {
                div()
                    .scene_probe("reading-float")
                    .rounded(px(8.))
                    .bg(rgb(gpui_view::frame_palette().sheet))
                    .py(px(8.))
                    .overflow_hidden()
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .child(body.size_full())
            } else {
                body
            };
            panel_entry(
                body.flex_none()
                    .w(px(width))
                    .occlude()
                    .absolute()
                    .when(start, |p| p.top_0().left_0().h_full())
                    .when(!start && !self.focus, |p| p.top_0().right_0().h_full())
                    .when(!start && self.focus, |p| {
                        p.top(px(8.)).bottom(px(8.)).right(px(8.))
                    }),
                if start {
                    "reading-left-in"
                } else {
                    "reading-right-in"
                },
            )
        };
        div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .child(center),
            )
            .children(left.map(|body| panel(body, self.left, true)))
            .children(right.map(|body| panel(body, self.right, false)))
            .into_any_element()
    }
}

fn label(text: &'static str, palette: ShellPalette) -> Div {
    shell::mono()
        .text_size(px(11.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(rgb(palette.secondary_ink))
        .child(text)
}

fn status_line(
    title: &str,
    status: &str,
    summary: Option<String>,
    palette: ShellPalette,
    section: &str,
    index: usize,
) -> Div {
    let (mark, ink) = match status {
        "completed" | "done" | "success" => ("✓", palette.success_ink),
        "failed" | "error" => ("×", palette.danger_ink),
        "running" | "pending" => ("◌", palette.current_ink),
        _ => ("·", palette.secondary_ink),
    };
    div()
        .scene_probe(&format!("reading-{section}-{index}-{status}"))
        .flex()
        .gap_2()
        .items_center()
        .w_full()
        .child(shell::mono().text_color(rgb(ink)).child(mark))
        .child(div().flex_1().min_w_0().child(view::safe_text(title)))
        .child(
            shell::mono()
                .text_color(rgb(palette.secondary_ink))
                .text_size(px(11.))
                .child(summary.unwrap_or_else(|| view::safe_text(status))),
        )
}

impl Desktop {
    pub(super) fn reading_action(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        let menu = self.reading.menu;
        self.reading.menu = false;
        match action {
            Action::Menu => {
                self.reading.menu = !menu;
                window.focus(&self.panel_switches[if menu { 2 } else { 0 }], cx);
            }
            Action::Left => {
                self.reading.left = !self.reading.left;
                if self.reading.left {
                    self.focus_field("sessions-search", window, cx);
                } else {
                    self.focus_panel_switch(0, window, cx);
                }
            }
            Action::Project => {
                let open = !self.state.project_panel;
                if self.write(Intent::ProjectPanel(open)) {
                    if open {
                        if self.companion.state.open {
                            self.handle_companion(companion::Action::Close, window, cx);
                        }
                        self.reading.right = false;
                        window.focus(&self.reading_focus, cx);
                    } else {
                        self.focus_panel_switch(3, window, cx);
                    }
                }
            }
            Action::Right => {
                if self.state.project_panel {
                    self.write(Intent::ProjectPanel(false));
                }
                self.reading.right = !self.reading.right;
                if self.reading.right {
                    window.focus(&self.reading_focus, cx);
                } else {
                    self.focus_panel_switch(1, window, cx);
                }
            }
            Action::Select(key) if self.reading.right && self.atelier_view == View::Timeline => {
                self.reading.selection = Some(key);
            }
            Action::Select(_) => {}
        }
    }

    fn focus_panel_switch(&self, index: usize, window: &mut Window, cx: &mut App) {
        let target = if f32::from(window.viewport_size().width) < 1200. {
            2
        } else {
            index
        };
        window.focus(&self.panel_switches[target], cx);
    }

    fn panel_buttons(&self, palette: ShellPalette) -> Div {
        let inspector = self.atelier_view == View::Timeline;
        let mut buttons = div().flex().gap_2();
        for (id, title, icon, open, action) in [
            (
                "reading-toggle-sessions",
                "Sessions",
                icons::Icon::Sessions,
                self.reading.left,
                Action::Left,
            ),
            (
                "reading-toggle-project",
                "Project",
                icons::Icon::People,
                self.state.project_panel,
                Action::Project,
            ),
            (
                "reading-toggle-changes",
                if inspector { "Inspector" } else { "Changes" },
                if inspector {
                    icons::Icon::Inspector
                } else {
                    icons::Icon::Changes
                },
                self.reading.right,
                Action::Right,
            ),
        ] {
            let switch = match action {
                Action::Project => 3,
                Action::Right => 1,
                _ => 0,
            };
            let ink = if open {
                palette.current_ink
            } else {
                palette.secondary_ink
            };
            let tx = self.sender.clone();
            let body = div()
                .flex()
                .gap_1()
                .items_center()
                .child(icons::icon(icon, 16., ink))
                .when(self.reading.menu, |body| body.child(title));
            buttons = buttons.child(
                gpui_view::action_button_with_body(
                    id.into(),
                    body,
                    title.into(),
                    Some(open),
                    Rc::new(move || {
                        let _ = tx.try_send(super::Action::Reading(action.clone()));
                    }),
                )
                .tooltip(icons::hint(title, palette))
                .track_focus(&self.panel_switches[switch])
                .aria_expanded(open)
                .relative()
                .flex()
                .items_center()
                .flex_none()
                .h(px(32.))
                .min_w(px(32.))
                .justify_center()
                .px_1()
                .py_0()
                .text_size(px(13.))
                .text_color(rgb(ink))
                .when(open, |button| {
                    button.child(
                        div()
                            .absolute()
                            .left(px(8.))
                            .bottom_0()
                            .w(px(16.))
                            .h(px(2.))
                            .bg(rgb(palette.accent_graphic))
                            .scene_probe("reading-panel-indicator"),
                    )
                })
                .hover(move |style| style.bg(rgb(palette.hover)))
                .focus_visible(move |style| {
                    style.bg(rgb(palette.chrome)).shadow(shell::glow(palette))
                }),
            );
        }
        buttons
    }
    pub(super) fn panel_controls(&self, width: f32, palette: ShellPalette) -> Div {
        let group = div()
            .flex_none()
            .pl_2()
            .border_l_1()
            .border_color(rgb(palette.divider));
        if width < 1200. {
            return group.child(
                shell::text_action(
                    self.button(
                        "reading-panels",
                        "Panels",
                        Some(self.reading.menu),
                        super::Action::Reading(Action::Menu),
                    ),
                    palette,
                )
                .bg(rgb(palette.chrome))
                .track_focus(&self.panel_switches[2])
                .scene_probe("reading-panels")
                .aria_expanded(self.reading.menu),
            );
        }
        group.child(self.panel_buttons(palette))
    }
    pub(super) fn panel_menu(&self, width: f32, palette: ShellPalette) -> Option<AnyElement> {
        (self.reading.menu && width < 1200. && self.atelier_workspace()).then(|| {
            panel_entry(
                div()
                    .scene_probe("reading-panel-menu")
                    .absolute()
                    .right_3()
                    .top(px(50.))
                    .p_3()
                    .rounded(px(8.))
                    .occlude()
                    .bg(rgb(palette.sheet))
                    .shadow(shell::lifted(palette))
                    .child(self.panel_buttons(palette)),
                "reading-menu-in",
            )
        })
    }

    pub(super) fn reading_project(&self, state: &State, palette: ShellPalette) -> Div {
        let revision = state.connection.revision();
        let selected = state.chat.selected_session.as_deref();
        let mut body = column().px_4().gap_3();
        let mut found = false;
        let mut project_home = None;
        if let (Some(groups), Some(revision)) = (view::visible(&state.projects, revision), revision)
        {
            for group in groups {
                let roster = crate::members::roster(group);
                if !roster
                    .iter()
                    .any(|(member, _)| Some(member.session_id.as_str()) == selected)
                {
                    continue;
                }
                found = true;
                project_home = Some(group.id.clone());
                body = body
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(view::safe_text(&group.name)),
                    )
                    .child(label("SESSIONS", palette));
                for (member, role) in roster {
                    let current = Some(member.session_id.as_str()) == selected;
                    let title = view::safe_text(&member.title);
                    let session_id = member.session_id.clone();
                    let tx = self.sender.clone();
                    let item = column()
                        .gap_1()
                        .child(div().truncate().text_size(px(14.)).child(title.clone()))
                        .child(
                            shell::mono()
                                .text_size(px(12.))
                                .text_color(rgb(if current {
                                    palette.current_ink
                                } else {
                                    palette.secondary_ink
                                }))
                                .child(format!("{role} · {}", view::safe_text(&member.state))),
                        );
                    body = body.child(
                        gpui_view::action_button_with_body(
                            format!("reading-member-{}-{session_id}", group.id),
                            item,
                            format!("{role}: {title}"),
                            Some(current),
                            Rc::new(move || {
                                if !current {
                                    let _ =
                                        tx.try_send(super::Action::Intent(Intent::SelectSession {
                                            revision,
                                            session_id: session_id.clone(),
                                        }));
                                }
                            }),
                        )
                        .w_full()
                        .py_2()
                        .when(current, |row| {
                            row.bg(rgb(palette.selected))
                                .border_l_2()
                                .border_color(rgb(palette.accent_graphic))
                        })
                        .hover(move |style| style.bg(rgb(palette.hover))),
                    );
                }
            }
        }
        if !found {
            body = body.child(match &state.projects {
                Read::Loading => "Loading projects…".into(),
                Read::Failed(reason) => view::safe_text(reason),
                Read::Ready(data) if Some(data.revision) == revision => {
                    "This Session is not in a Project.".into()
                }
                _ => "Projects unavailable.".into(),
            });
        }
        column()
            .scene_probe("reading-project")
            .bg(rgb(palette.sheet))
            .text_color(rgb(palette.ink))
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .px_3()
                    .child(label("PROJECT", palette).flex_1())
                    .child(self.icon_button(
                        "project-panel-refresh",
                        "Refresh projects",
                        icons::Icon::Refresh,
                        palette,
                        super::Action::Intent(Intent::ProjectPanel(true)),
                    ))
                    .child(self.icon_button(
                        "project-panel-close",
                        "Collapse project",
                        icons::Icon::Close,
                        palette,
                        super::Action::Reading(Action::Project),
                    )),
            )
            .child(scroll_panel("project-panel-roster", body))
            .when_some(project_home, |panel, group| {
                panel.child(
                    shell::text_action(
                        self.button(
                            "project-panel-home",
                            "Open Project home",
                            None,
                            super::Action::Intent(Intent::SelectProject(group)),
                        ),
                        palette,
                    )
                    .mx_3(),
                )
            })
            .child(
                shell::text_action(
                    self.button(
                        "project-panel-open",
                        "All projects",
                        None,
                        super::Action::Intent(Intent::Show(Page::Projects)),
                    ),
                    palette,
                )
                .mx_3()
                .mb_3(),
            )
    }

    pub(super) fn reading_sessions(
        &mut self,
        state: &State,
        palette: ShellPalette,
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        let new = if state.connection.revision().is_some() {
            self.icon_button(
                "reading-new",
                "New chat",
                icons::Icon::Plus,
                palette,
                super::Action::Intent(Intent::NewChat),
            )
        } else {
            gpui_view::disabled_button("reading-new".into(), "+", "New chat".into())
        };
        column()
            .track_focus(&self.sessions_focus)
            .scene_probe("reading-sessions")
            .border_r_1()
            .border_color(rgb(palette.divider))
            .bg(rgb(palette.recess))
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(64.))
                    .px_4()
                    .child(label("SESSIONS", palette).flex_1())
                    .child(new)
                    .child(self.icon_button(
                        "reading-close-sessions",
                        "Collapse Sessions",
                        icons::Icon::Close,
                        palette,
                        super::Action::Reading(Action::Left),
                    )),
            )
            .child(self.session_directory(
                state,
                palette,
                gpui_view::frame_motion(),
                window,
                cx,
                true,
            ))
    }

    pub(super) fn recorded_activity(&self, mut body: Div, palette: ShellPalette) -> Div {
        let state = &self.state;
        let Some(messages) = view::displayable(&state.chat.transcript, &state.connection) else {
            return body;
        };
        let units = crate::atelier::units(
            messages,
            state.chat.session.as_ref().is_some_and(|row| row.running),
        );
        let section = |title| {
            label(title, palette)
                .pt_5()
                .border_t_1()
                .border_color(rgb(palette.divider))
        };
        let checks = units
            .iter()
            .flat_map(|unit| &unit.shells)
            .filter(|shell| matches!(shell.title.as_str(), "Run tests" | "Build project"))
            .collect::<Vec<_>>();
        if !checks.is_empty() {
            body = body
                .child(section("CHECKS").scene_probe("reading-checks"))
                .children(checks.into_iter().enumerate().map(|(index, check)| {
                    status_line(
                        &check.title,
                        &check.status,
                        check.summary.clone(),
                        palette,
                        "checks",
                        index,
                    )
                }));
        }

        let mut activity = messages
            .iter()
            .flat_map(|message| &message.parts)
            .filter_map(|part| {
                let ui::MessagePart::Tool {
                    name,
                    status,
                    time,
                    error,
                    structured,
                    ..
                } = part
                else {
                    return None;
                };
                let (status, outcome) = crate::atelier::tool_outcome(
                    name,
                    status,
                    structured.as_deref(),
                    error.is_some(),
                );
                let duration = view::format_tool_duration(*time);
                let summary = if status == "failed" {
                    outcome.or(duration)
                } else {
                    duration
                };
                Some((name, status, summary))
            })
            .enumerate()
            .map(|(index, (name, status, summary))| {
                status_line(name, status, summary, palette, "activity", index)
            })
            .peekable();
        if activity.peek().is_some() {
            body = body
                .child(section("ACTIVITY").scene_probe("reading-activity"))
                .children(activity);
        }

        body
    }

    pub(super) fn reading_changes(
        &self,
        state: &State,
        palette: ShellPalette,
        units: &[Unit],
        selection: Option<&Row>,
    ) -> Div {
        let inspector = self.atelier_view == View::Timeline;
        let unit = selection.and_then(|row| units.iter().find(|unit| unit.id == row.unit));
        let matches = |message: &str| {
            !inspector || unit.is_some_and(|unit| unit.message_ids.iter().any(|id| id == message))
        };
        let origins = crate::captured_origin::current(state);
        let files = origins
            .into_iter()
            .flat_map(|o| &o.groups)
            .filter(|group| matches(&group.message))
            .flat_map(|group| {
                (0..group.files.len().max(1)).map(move |n| (group, group.files.get(n)))
            })
            .enumerate()
            .filter(|(index, _)| {
                selection.is_none_or(|row| {
                    row.event == Event::Artifact
                        && row
                            .artifact
                            .map_or(*index >= crate::atelier::FILES, |i| i == *index)
                })
            })
            .collect::<Vec<_>>();
        let mut body = column()
            .id("reading-evidence")
            .overflow_y_scroll()
            .min_h_0()
            .flex_1()
            .gap_4()
            .px_5()
            .pb_6();
        if let Some(row) = selection {
            body = body.child(
                shell::mono()
                    .text_color(rgb(palette.current_ink))
                    .child(view::safe_text(&row.kicker)),
            );
            if row.event != Event::Artifact || files.is_empty() {
                let text = match row.event {
                    Event::Reply => unit.and_then(|unit| unit.answer.as_ref()),
                    Event::Prompt => unit.and_then(|unit| unit.prompt.as_ref()),
                    _ => None,
                }
                .unwrap_or(&row.title);
                body = body
                    .child(div().text_size(px(16.)).child(view::safe_text(text)))
                    .children(row.summary.as_ref().map(|summary| {
                        shell::mono()
                            .text_color(rgb(palette.secondary_ink))
                            .child(view::safe_text(summary))
                    }));
            }
            if let Some(status) = row.state {
                body = body.child(shell::mono().child(crate::timeline::pill_label(status)));
            }
        } else if inspector {
            body = body.child("Select an event to inspect it.");
        } else if files.is_empty() {
            body = body.child(match &state.chat.captured_origins {
                Read::Loading => "Loading captured changes…",
                Read::Failed(_) => "Captured changes unavailable.",
                _ => "No captured changes reported.",
            });
        }
        if origins.is_some_and(|o| o.partial) && !files.is_empty() {
            body = body.child(label("PARTIAL CAPTURE", palette));
        }
        for (index, (group, file)) in files {
            let path = file.map_or(&group.path, |file| &file.path);
            let counts = if let Some(file) = file {
                file.patch.as_deref().map(crate::atelier::count_patch)
            } else {
                Some((group.additions, group.deletions))
            };
            body = body
                .child(
                    div()
                        .flex()
                        .gap_3()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(17.))
                                .child(view::safe_text(path)),
                        )
                        .when_some(counts, |line, (plus, minus)| {
                            line.child(
                                shell::mono()
                                    .text_color(rgb(palette.success_ink))
                                    .child(format!("+{plus}")),
                            )
                            .child(
                                shell::mono()
                                    .text_color(rgb(palette.danger_ink))
                                    .child(format!("−{minus}")),
                            )
                        }),
                )
                .child(
                    shell::mono()
                        .text_size(px(12.))
                        .text_color(rgb(palette.secondary_ink))
                        .child(view::safe_text(&group.status)),
                );
            if let Some(file) = file {
                body = body.child(
                    div()
                        .id(format!("reading-file-{index}"))
                        .scene_probe("reading-patch")
                        .scene_probe(&format!("reading-patch-{index}"))
                        .child(companion::reading_patch(
                            &file.path,
                            file.patch.as_deref().unwrap_or_default(),
                            palette,
                        )),
                );
            }
        }
        let section = |title| {
            label(title, palette)
                .pt_5()
                .border_t_1()
                .border_color(rgb(palette.divider))
        };
        let checks = units
            .iter()
            .filter(|candidate| !inspector || unit.is_some_and(|unit| unit.id == candidate.id))
            .flat_map(|unit| &unit.shells)
            .filter(|shell| matches!(shell.title.as_str(), "Run tests" | "Build project"))
            .collect::<Vec<_>>();
        if !checks.is_empty() {
            body = body
                .child(section("CHECKS").scene_probe("reading-checks"))
                .children(checks.into_iter().enumerate().map(|(index, check)| {
                    status_line(
                        &check.title,
                        &check.status,
                        check.summary.clone(),
                        palette,
                        "checks",
                        index,
                    )
                }));
        }
        if let Some(row) = selection {
            body = body.child(
                shell::text_action(
                    self.button(
                        "reading-open-focus",
                        "Open in Focus  →",
                        None,
                        super::Action::AtelierSheet(row.unit.clone(), row.key.clone()),
                    ),
                    palette,
                )
                .scene_probe("reading-open-focus"),
            );
        }
        column()
            .scene_probe(if inspector {
                "reading-inspector"
            } else {
                "reading-changes"
            })
            .bg(rgb(palette.recess))
            .border_l_1()
            .border_color(rgb(palette.divider))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .h(px(64.))
                    .px_5()
                    .child(
                        label(
                            if inspector {
                                "SELECTED EVENT"
                            } else {
                                "CHANGES"
                            },
                            palette,
                        )
                        .flex_1(),
                    )
                    .children(
                        selection
                            .and_then(|row| row.offset)
                            .map(|ms| shell::mono().child(crate::timeline::offset_label(ms))),
                    )
                    .child(self.icon_button(
                        "reading-close-right",
                        if inspector {
                            "Collapse Inspector"
                        } else {
                            "Collapse Changes"
                        },
                        icons::Icon::Close,
                        palette,
                        super::Action::Reading(Action::Right),
                    )),
            )
            .child(body)
    }
}
