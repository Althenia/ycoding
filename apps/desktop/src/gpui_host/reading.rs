use super::*;
use crate::{
    atelier::{Unit, View},
    presentation::ShellPalette,
    timeline::{Event, Row, State as Phase, Timeline},
};

#[derive(Clone)]
pub(super) enum Action {
    Menu,
    Left,
    Right,
    Project,
    Activity,
    Select(EventKey),
    Shells,
    Failures,
    From(Option<EventKey>),
    Through(Option<EventKey>),
}

#[derive(Clone, PartialEq)]
pub(super) enum EventKey {
    Attempt(String),
    Item(String, Event, String, Option<usize>),
}

impl From<&Row> for EventKey {
    fn from(row: &Row) -> Self {
        if row.shell_part.is_some() {
            Self::Attempt(row.key.clone())
        } else {
            Self::Item(row.unit.clone(), row.event, row.key.clone(), row.artifact)
        }
    }
}

impl EventKey {
    fn matches(&self, row: &Row) -> bool {
        match self {
            Self::Attempt(key) => row.shell_part.is_some() && row.key == *key,
            Self::Item(unit, event, key, artifact) => {
                row.unit == *unit
                    && row.event == *event
                    && row.key == *key
                    && row.artifact == *artifact
            }
        }
    }

    fn index(&self, line: &Timeline) -> Option<usize> {
        line.rows.iter().position(|row| self.matches(row))
    }
}

pub(super) fn open_event(row: &Row) -> super::Action {
    if row.shell_part.is_some() {
        super::Action::Evidence(evidence::Action::Inspect(row.key.clone()))
    } else {
        super::Action::AtelierSheet(row.unit.clone(), row.key.clone())
    }
}

#[derive(Default)]
pub(super) struct TimelineScroll {
    jump: Option<EventKey>,
    anchor: Option<(EventKey, f32)>,
    focused: Option<EventKey>,
    position: Option<Option<String>>,
}

impl TimelineScroll {
    pub(super) fn adjust(
        &mut self,
        line: &Timeline,
        tops: &[f32],
        scroll: &ScrollHandle,
        follow: bool,
        focused: Option<(usize, f32)>,
    ) -> bool {
        let bounds = scroll.bounds();
        let top = f32::from(bounds.top());
        let height = f32::from(bounds.size.height);
        let mut offset = scroll.offset();
        let old = f32::from(offset.y);
        let max = f32::from(scroll.max_offset().y);
        let position = |i: usize| tops[i] - top - old;
        let newly_focused = focused.filter(|(i, _)| {
            self.focused
                .as_ref()
                .is_none_or(|key| !key.matches(&line.rows[*i]))
        });
        self.focused = focused.map(|(i, _)| (&line.rows[i]).into());
        let next = if let Some(index) = self.jump.as_ref().and_then(|key| key.index(line)) {
            self.jump = None;
            let target = (height / 3.).min((height - 64.).max(4.));
            if index > 0
                && line.rows[index].shell_part.is_some()
                && line.rows[index - 1].event == Event::Tool
                && line.rows[index - 1].unit == line.rows[index].unit
            {
                (tops[index] - tops[index - 1] + 4.).min((height - 64.).max(4.)) - position(index)
            } else {
                target - position(index)
            }
        } else if let Some((i, row_height)) = newly_focused {
            let y = position(i) + old;
            old + y.clamp(4., (height - row_height - 4.).max(4.)) - y
        } else if (!follow || max + old > 24.)
            && let Some((key, prior)) = &self.anchor
            && let Some(index) = key.index(line)
        {
            old + prior - position(index)
        } else {
            old
        }
        .clamp(-max, 0.);
        let first = tops
            .iter()
            .rposition(|y| *y + next - old <= top)
            .unwrap_or(0);
        self.anchor = Some(((&line.rows[first]).into(), position(first)));
        self.position = Some((max + next > 24.).then(|| line.rows[first].unit.clone()));
        if (next - old).abs() < 0.5 {
            return false;
        }
        offset.y = px(next);
        scroll.set_offset(offset);
        true
    }
}

#[derive(Default)]
pub(super) struct Panels {
    pub(super) menu: bool,
    pub(super) left: bool,
    pub(super) right: bool,
    pub(super) selection: Option<EventKey>,
    pub(super) timeline_scroll: Rc<RefCell<TimelineScroll>>,
    from: Option<EventKey>,
    through: Option<EventKey>,
    shells: bool,
    failures: bool,
}

pub(super) struct Layout {
    pub(super) center: f32,
    pub(super) right: f32,
    focus: bool,
}

impl Panels {
    pub(super) fn follow_latest(&mut self) {
        self.selection = None;
        self.from = None;
        self.through = None;
        self.shells = false;
        self.failures = false;
        *self.timeline_scroll.borrow_mut() = TimelineScroll::default();
    }

    /// The prompt at the top of the Timeline; `Some(None)` while it follows the newest events.
    pub(super) fn position(&self) -> Option<Option<String>> {
        self.timeline_scroll.borrow().position.clone()
    }

    pub(super) fn follows_tail(&self) -> bool {
        self.selection.is_none() && !self.is_filtered()
    }

    fn is_filtered(&self) -> bool {
        self.from.is_some() || self.through.is_some() || self.shells || self.failures
    }

    pub(super) fn reveal(&mut self, row: &Row) {
        self.jump_to(row.into());
    }

    pub(super) fn return_to_attempt(&mut self, key: &str) {
        self.jump_to(EventKey::Attempt(key.into()));
    }

    fn jump_to(&mut self, key: EventKey) {
        self.selection = Some(key);
        self.timeline_scroll.borrow_mut().jump = self.selection.clone();
    }

    pub(super) fn filtered(&mut self, line: Timeline) -> Timeline {
        if !self.is_filtered() {
            return line;
        }
        let mut start = self
            .from
            .as_ref()
            .map_or(0, |key| key.index(&line).unwrap_or(line.rows.len()));
        let mut end = self
            .through
            .as_ref()
            .map_or(line.rows.len(), |key| key.index(&line).map_or(0, |i| i + 1));
        if let Some(i) = self
            .timeline_scroll
            .borrow()
            .jump
            .as_ref()
            .and_then(|key| key.index(&line))
        {
            if i < start {
                self.from = None;
                start = 0;
            }
            if i >= end {
                self.through = None;
                end = line.rows.len();
            }
            self.shells &= line.rows[i].shell_part.is_some();
            self.failures &= line.rows[i].state == Some(Phase::Failed);
        }
        line.filtered(|i, row| {
            (start..end).contains(&i)
                && (!self.shells || row.shell_part.is_some())
                && (!self.failures || row.state == Some(Phase::Failed))
        })
    }

    pub(super) fn layout(&self, room: f32, center: f32, view: View, project: bool) -> Layout {
        let right = if !self.right && !project {
            0.
        } else if room < 1200. {
            320.
        } else if view == View::Timeline && !project {
            506.
        } else {
            440.
        };
        Layout {
            right,
            center,
            focus: view == View::Focus,
        }
    }
    pub(super) fn selected<'a>(&self, line: &'a Timeline) -> Option<&'a Row> {
        if !self.right && !matches!(self.selection, Some(EventKey::Attempt(_))) {
            return None;
        }
        if let Some(key) = &self.selection {
            return line.rows.iter().find(|row| key.matches(row));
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
    pub(super) fn render(&self, center: AnyElement, right: Option<Div>) -> AnyElement {
        let panel = |body: Div, width: f32| {
            let body = if self.focus {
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
                    .when(!self.focus, |p| p.top_0().right_0().h_full())
                    .when(self.focus, |p| p.top(px(8.)).bottom(px(8.)).right(px(8.))),
                "reading-right-in",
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
            .children(right.map(|body| panel(body, self.right)))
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
            Action::Activity => {
                self.focus_panel_switch(3, window, cx);
                self.handle_companion(
                    companion::Action::Show(crate::companion::Tab::Activity),
                    window,
                    cx,
                );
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
                let selected = match &key {
                    EventKey::Attempt(key) => Some(key.clone()),
                    EventKey::Item(..) => None,
                };
                if self.evidence.selected != selected {
                    if self.evidence.selected.is_none() {
                        self.reading.timeline_scroll.borrow_mut().jump = Some(key.clone());
                    }
                    self.evidence.close();
                    self.evidence.selected = selected;
                }
                self.reading.selection = Some(key);
            }
            Action::Select(_) => {}
            Action::Shells => self.reading.shells = !self.reading.shells,
            Action::Failures => self.reading.failures = !self.reading.failures,
            Action::From(key) => self.reading.from = key,
            Action::Through(key) => self.reading.through = key,
        }
    }

    pub(in crate::gpui_host) fn timeline_controls(
        &self,
        line: &Timeline,
        palette: ShellPalette,
    ) -> AnyElement {
        let panels = &self.reading;
        let target = panels.selected(line).map(EventKey::from);
        let control = |id: &str, text: &str, hint: &str, active: bool, action: Option<Action>| {
            let button = if let Some(action) = action {
                shell::text_action(
                    self.button(id, text, Some(active), super::Action::Reading(action)),
                    palette,
                )
                .aria_label(hint.to_owned())
                .when(!active, |button| {
                    button.text_color(rgb(palette.secondary_ink))
                })
            } else {
                gpui_view::disabled_button(
                    id.into(),
                    text,
                    format!("{hint}. Select an event in Inspector first"),
                )
                .text_color(rgb(palette.secondary_ink))
            };
            button
                .flex_none()
                .min_h(px(32.))
                .flex()
                .items_center()
                .px_1()
                .text_size(px(12.))
                .tooltip(icons::hint(hint, palette))
        };
        let endpoint = |id, text, name, active, update: fn(Option<EventKey>) -> Action| {
            let (hint, action) = if active {
                (format!("Clear range {name}"), Some(update(None)))
            } else {
                (
                    format!("Set range {name} at selected event"),
                    target.clone().map(|key| update(Some(key))),
                )
            };
            control(id, text, &hint, active, action)
        };
        div()
            .id("timeline-controls")
            .role(Role::Group)
            .aria_label("Inspect and filter resident events. Pending decisions stay visible.")
            .flex()
            .flex_wrap()
            .items_center()
            .min_w_0()
            .gap_1()
            .child(control(
                "timeline-inspect",
                "Inspect",
                "Inspect events in Timeline",
                panels.right,
                Some(Action::Right),
            ))
            .child(control(
                "timeline-shells",
                "Shells",
                "Show only shell attempts",
                panels.shells,
                Some(Action::Shells),
            ))
            .child(control(
                "timeline-failed",
                "Failed",
                "Show only failed events",
                panels.failures,
                Some(Action::Failures),
            ))
            .child(endpoint(
                "timeline-from",
                "From here",
                "start",
                panels.from.is_some(),
                Action::From,
            ))
            .child(endpoint(
                "timeline-through",
                "To here",
                "end",
                panels.through.is_some(),
                Action::Through,
            ))
            .into_any_element()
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
                .hover(move |style| crate::gpui_host::shell::raise(style, palette))
                .focus_visible(move |style| {
                    style.bg(rgb(palette.chrome)).shadow(shell::glow(palette))
                }),
            );
        }
        if self.evidence.selected.is_none() && self.evidence.followed.is_some() {
            buttons = buttons.child(
                shell::text_action(
                    self.button(
                        "return-to-evidence",
                        "Return to evidence",
                        None,
                        super::Action::Evidence(evidence::Action::Revisit),
                    ),
                    palette,
                )
                .scene_probe("return-to-evidence")
                .aria_label("Return to evidence")
                .flex_none(),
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
        let mut body = column().px_4().gap_1();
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
                body = body.child(
                    div()
                        .text_size(px(20.))
                        .line_height(px(26.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(view::safe_text(&group.name)),
                );
                for (index, (member, role)) in roster.into_iter().enumerate() {
                    if index == 0 {
                        body = body.child(
                            label("MASTER", palette)
                                .mt_2()
                                .scene_probe("project-masters"),
                        );
                    } else if index == 1 {
                        body = body.child(
                            label("MEMBERS", palette)
                                .scene_probe("project-members")
                                .mt_2()
                                .border_t_1()
                                .border_color(rgb(palette.divider))
                                .pt_3(),
                        );
                    }
                    let current = Some(member.session_id.as_str()) == selected;
                    let title = view::safe_text(&member.title);
                    let session_id = member.session_id.clone();
                    let tx = self.sender.clone();
                    let status = if member.state.trim().is_empty() {
                        "No state from the runtime".into()
                    } else {
                        crate::team::state_label(&view::safe_text(&member.state))
                    };
                    let (ink, dot) = match member.state.as_str() {
                        "running" => (palette.current_ink, palette.accent_graphic),
                        "waiting" => (palette.warning_ink, palette.warning_graphic),
                        "failed" => (palette.danger_ink, palette.danger_graphic),
                        "completed" => (palette.success_ink, palette.success_graphic),
                        _ => (palette.secondary_ink, palette.tertiary_ink),
                    };
                    let item = div()
                        .flex()
                        .w_full()
                        .min_w_0()
                        .items_start()
                        .gap_3()
                        .child(
                            div()
                                .scene_probe(&format!("project-title-{session_id}"))
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(gpui::rems(0.875))
                                .line_height(gpui::rems(1.25))
                                .child(title.clone()),
                        )
                        .child(
                            shell::state_mark(status.clone(), ink, dot)
                                .scene_probe(&format!("project-state-{session_id}"))
                                .w(px(86.)),
                        );
                    body = body.child(
                        gpui_view::action_button_with_body(
                            format!("reading-member-{}-{session_id}", group.id),
                            item,
                            format!("{role}: {title}, {status}"),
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
                        .flex_none()
                        .border_l_2()
                        .border_color(gpui::transparent_black())
                        .py_2()
                        .when(current, |row| {
                            row.scene_probe("project-current")
                                .bg(rgb(palette.selected))
                                .border_color(rgb(palette.accent_graphic))
                        })
                        .hover(move |style| crate::gpui_host::shell::raise(style, palette)),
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
                        "project-panel-activity",
                        "Open Session Activity",
                        icons::Icon::Inspector,
                        palette,
                        super::Action::Reading(Action::Activity),
                    ))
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

    pub(super) fn sessions_actions(&self, palette: ShellPalette) -> Div {
        let new = if self.state.connection.revision().is_some() {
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
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .child(new)
            .child(self.icon_button(
                "reading-close-sessions",
                "Collapse Sessions",
                icons::Icon::Close,
                palette,
                super::Action::Reading(Action::Left),
            ))
    }

    pub(super) fn reading_sessions(
        &mut self,
        state: &State,
        palette: ShellPalette,
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        column()
            .track_focus(&self.sessions_focus)
            .scene_probe("reading-sessions")
            .bg(rgb(palette.recess))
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
                if let ui::MessagePart::Video(card) = part {
                    let job = crate::video::current_receipt(state, &card.job);
                    return Some((
                        job.stage.label(),
                        job.stage.as_str(),
                        crate::view::format_tool_duration(card.time),
                    ));
                }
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
                Some((part.image_outcome().unwrap_or(name), status, summary))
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
                    Event::Reply => row.key.strip_prefix("reply:").and_then(|key| {
                        let (message, ordinal) = key.rsplit_once(':')?;
                        let message = view::displayable(&state.chat.transcript, &state.connection)?
                            .iter()
                            .find(|entry| entry.id == message)?;
                        match message.parts.get(ordinal.parse::<usize>().ok()?) {
                            Some(
                                ui::MessagePart::Text(text) | ui::MessagePart::Reply { text, .. },
                            ) => Some(message.display_text(text)),
                            None if !message.text.is_empty() => {
                                Some(message.display_text(&message.text))
                            }
                            _ => None,
                        }
                    }),
                    Event::Prompt => unit.and_then(|unit| unit.prompt.as_deref()).map(Into::into),
                    _ => None,
                }
                .unwrap_or_else(|| row.title.as_str().into());
                body = body
                    .child(div().text_size(px(16.)).child(view::safe_text(&text)))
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
            body = body.child(if self.reading.selection.is_some() {
                "The selected event is not in this view. Clear filters or load older history."
            } else {
                "Select an event to inspect it."
            });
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
            .filter(|shell| {
                selection.is_none_or(|row| row.shell_part.is_none() || row.key == shell.key())
            })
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
                        open_event(row),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn attempt(unit: &str, message: &str, part: &str, phase: Phase) -> Row {
        Row {
            unit: unit.into(),
            key: crate::atelier::attempt_key(message, part),
            shell_part: Some(part.into()),
            event: Event::Tool,
            state: Some(phase),
            title: "Run tests".into(),
            kicker: "Shell".into(),
            lane: 0,
            summary: None,
            gate_owner: None,
            artifact: None,
            offset: None,
        }
    }

    fn history(rows: Vec<Row>) -> Timeline {
        Timeline {
            rows,
            lanes: Vec::new(),
            running: false,
        }
    }

    #[test]
    fn selection_follows_the_attempt_when_paging_finds_its_prompt_and_never_substitutes_a_sibling()
    {
        let mut panels = Panels {
            right: true,
            ..Panels::default()
        };
        let partial = attempt("reply", "reply", "check", Phase::Failed);
        panels.reveal(&partial);
        let other = attempt("prompt", "earlier", "check", Phase::Done);
        let failed = attempt("prompt", "reply", "check", Phase::Failed);
        let loaded = panels.filtered(history(vec![other.clone(), failed.clone()]));
        assert_eq!(panels.selected(&loaded), Some(&failed));
        assert!(panels.selected(&history(vec![other])).is_none());
        assert!(!panels.follows_tail());
        panels.right = false;
        panels.follow_latest();
        panels.return_to_attempt(&failed.key);
        assert_eq!(panels.selected(&loaded), Some(&failed));
    }

    #[test]
    fn timeline_range_and_filters_follow_exact_boundaries_until_follow_latest() {
        let setup = attempt("a", "setup", "check", Phase::Failed);
        let pass = attempt("a", "pass", "check", Phase::Done);
        let fail = attempt("b", "reply", "check", Phase::Failed);
        let retry = attempt("b", "retry", "check", Phase::Running);
        let line = history(vec![setup, pass.clone(), fail.clone(), retry]);
        let mut panels = Panels {
            right: true,
            selection: Some((&fail).into()),
            from: Some((&pass).into()),
            through: Some((&fail).into()),
            shells: true,
            failures: true,
            ..Panels::default()
        };
        let filtered = panels.filtered(line.clone());
        assert_eq!(filtered.rows.as_slice(), std::slice::from_ref(&fail));
        assert_eq!(panels.selected(&filtered), Some(&fail));
        panels.failures = false;
        assert_eq!(panels.filtered(line.clone()).rows, [pass, fail]);
        assert!(!panels.follows_tail());
        panels.follow_latest();
        assert!(panels.follows_tail());
        assert!(panels.selection.is_none());
        assert_eq!(panels.filtered(line.clone()), line);
    }

    #[test]
    fn revealing_evidence_crosses_only_hiding_filters_once() {
        let pass = attempt("a", "pass", "check", Phase::Done);
        let fail = attempt("b", "reply", "check", Phase::Failed);
        let line = history(vec![pass.clone(), fail.clone()]);
        let mut panels = Panels {
            from: Some((&fail).into()),
            through: Some((&fail).into()),
            shells: true,
            failures: true,
            ..Panels::default()
        };
        panels.reveal(&pass);
        let visible = panels.filtered(line.clone());
        assert_eq!(visible, line);
        assert!(panels.from.is_none() && panels.through.is_some());
        assert!(panels.shells && !panels.failures);
        panels.timeline_scroll.borrow_mut().adjust(
            &visible,
            &[0., 80.],
            &ScrollHandle::new(),
            false,
            None,
        );
        panels.failures = true;
        assert_eq!(panels.filtered(line).rows, [fail]);
    }
}
