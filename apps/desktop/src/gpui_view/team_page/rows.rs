use super::*;
use crate::gpui_host::icons::{self, Icon};
use std::cell::{Cell, RefCell};

pub(super) fn device(state: &ui::State) -> Option<(&str, String)> {
    let (_, revision) = team::current(state)?;
    let system = crate::view::visible(&state.system, Some(revision))?;
    let device = crate::management::property(system.sections.get("Remote")?, "device")?;
    let id = crate::management::text(device, "deviceID")?.trim();
    let name = crate::management::text(device, "name")
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("Current machine");
    (!id.is_empty()).then(|| (id, safe_text(name)))
}

pub(super) fn machine(state: &ui::State) -> String {
    if let Some((_, name)) = device(state) {
        return name;
    }
    let mode = match state.connection.mode {
        Some(ui::Mode::Own) => "This Mac",
        Some(ui::Mode::Shared) => "Shared runtime",
        None => "Connected runtime",
    };
    match &state.connection.phase {
        ui::ConnectionPhase::Ready { pid, .. } => format!("{mode} · runtime {pid}"),
        _ => format!("{mode} · reconnecting"),
    }
}

pub(super) fn project<'a>(
    state: &'a ui::State,
    team: &Team,
    owner: &str,
) -> Option<&'a ui::ProjectGroup> {
    let (groups, _) = crate::view::displayable_at(&state.projects, &state.connection)?;
    let member = |group: &ui::ProjectGroup, id: &str| {
        group.master.session_id == id || group.members.iter().any(|member| member.session_id == id)
    };
    groups
        .iter()
        .find(|group| member(group, owner))
        .or_else(|| {
            if !team.children.iter().any(|child| child.session_id == owner) {
                return None;
            }
            groups.iter().find(|group| member(group, &team.session_id))
        })
}

pub(super) fn project_link(
    state: &ui::State,
    team: &Team,
    owner: &str,
    revision: Option<u64>,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
) -> Option<Stateful<Div>> {
    let group = project(state, team, owner)?;
    crate::view::visible(&state.projects, revision)?;
    let id = group.id.clone();
    let submit = submit.clone();
    Some(desk::pill(
        format!("team-project-link-{id}"),
        &safe_text(&group.name),
        Tone::Quiet,
        tokens::CONTROL_DENSE,
        palette,
        Rc::new(move || submit(Intent::SelectProject(id.clone()))),
    ))
}

pub(super) fn elapsed(record: &team::ShellRecord, now: u64) -> Option<String> {
    let end = if team::is_shell_running(&record.status) {
        now
    } else {
        record.completed_at? as u64
    };
    end.checked_sub(record.started_at as u64)
        .map(team::duration)
}

pub(super) fn record<'a>(
    state: &'a ui::State,
    shell: &ui::TeamShell,
) -> Option<&'a team::ShellRecord> {
    team::shell_record_for(shell_records_for(state), &shell.id).filter(|r| {
        r.owner_id == shell.owner_session_id && r.pid == shell.pid && r.status == shell.status
    })
}

pub(super) fn stop_shell(
    state: &ui::State,
    team: &Team,
    shell: &ui::TeamShell,
    revision: u64,
) -> Option<Intent> {
    record(state, shell)?;
    if !crate::team_control::shell_action_allowed(
        &shell.status,
        ShellAction::Stop,
        shell.pid,
        shell.pid,
    ) || state
        .team_shell_controls
        .result(revision, &team.session_id, &shell.id)
        .is_some_and(|result| !result.permits(ShellAction::Stop))
    {
        return None;
    }
    Some(Intent::TeamShellControl {
        revision,
        master_id: team.session_id.clone(),
        shell_id: shell.id.clone(),
        action: ShellAction::Stop,
        expected_pid: shell.pid,
    })
}

struct RowFocus {
    handle: FocusHandle,
    bounds: Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
}

#[derive(Default)]
pub(super) struct Navigation {
    handles: BTreeMap<String, FocusHandle>,
    previous: BTreeMap<String, FocusHandle>,
    visible: Vec<RowFocus>,
}

impl Navigation {
    pub(super) fn begin(&mut self) {
        self.previous = std::mem::take(&mut self.handles);
        self.visible.clear();
    }

    pub(super) fn finish(&mut self) {
        self.previous.clear();
    }

    pub(super) fn navigate(
        &self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut App,
        scroll: &ScrollHandle,
    ) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let Some(index) = self
            .visible
            .iter()
            .position(|row| row.handle.is_focused(window))
        else {
            return;
        };
        let target = match event.keystroke.key.as_str() {
            "up" => index.saturating_sub(1),
            "down" => (index + 1).min(self.visible.len() - 1),
            "home" => 0,
            "end" => self.visible.len() - 1,
            _ => return,
        };
        let target = &self.visible[target];
        window.focus(&target.handle, cx);
        if let Some(row) = target.bounds.get() {
            let viewport = scroll.bounds();
            let mut offset = scroll.offset();
            offset.y += (viewport.top() - row.top()).max(px(0.))
                + (viewport.bottom() - row.bottom()).min(px(0.));
            scroll.set_offset(offset);
        }
        cx.stop_propagation();
    }
}

pub(super) struct Rows<'a> {
    pub(super) data: &'a Team,
    pub(super) page: &'a Page,
    pub(super) revision: Option<u64>,
    pub(super) ops: &'a team::OpsState,
    pub(super) selection: &'a Entity<Selection>,
    pub(super) now: u64,
    pub(super) navigation: Rc<RefCell<Navigation>>,
    pub(super) cx: &'a App,
}

fn branch(item: Div, palette: ShellPalette, last: bool) -> Div {
    div()
        .relative()
        .ml(px(19.))
        .pl(px(35.))
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .w(px(27.))
                .h(gpui::relative(0.5))
                .border_l_1()
                .border_b_1()
                .border_color(rgb(palette.divider)),
        )
        .when(!last, |row| {
            row.child(
                div()
                    .absolute()
                    .left_0()
                    .bottom_0()
                    .h(gpui::relative(0.5))
                    .border_l_1()
                    .border_color(rgb(palette.divider)),
            )
        })
        .child(item)
}

impl Rows<'_> {
    pub(super) fn render(
        &self,
        tree: &team::TeamTree<'_>,
        children: &[&ui::TeamChild],
        shells: &[&ui::TeamShell],
    ) -> Div {
        let palette = self.page.palette;
        let mut list = desk::sheet_card(palette)
            .w_full()
            .max_w(px(1020.))
            .mx_auto()
            .px(px(tokens::EDGE))
            .py(px(tokens::RELATED))
            .rounded(px(18.));
        let running = self.ops.view == team::OpsView::Running;
        match self.ops.view {
            team::OpsView::Tree => {
                let title = self
                    .page
                    .state
                    .chat
                    .session
                    .as_ref()
                    .map(|row| safe_text(&row.title))
                    .unwrap_or_default();
                let lead = div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .min_w_0()
                    .child(icons::icon(
                        Icon::People,
                        tokens::ICON_NAVIGATION,
                        palette.accent_graphic,
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .truncate()
                                    .text_color(rgb(palette.ink))
                                    .text_size(px(18.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .child(line(
                                &format!(
                                    "Team lead · {} active subagents · {} shells",
                                    children
                                        .iter()
                                        .filter(|child| team::is_child_active(&child.status))
                                        .count(),
                                    shells.len()
                                ),
                                false,
                                palette,
                            )),
                    );
                let lead = if let Some(revision) = self.revision {
                    let send = self.page.submit.clone();
                    let session_id = self.data.session_id.clone();
                    action_button_with_body(
                        "team-lead-open".into(),
                        lead,
                        "Open team lead Session".into(),
                        None,
                        Rc::new(move || {
                            send(Intent::SelectSession {
                                revision,
                                session_id: session_id.clone(),
                            })
                        }),
                    )
                    .py_4()
                    .px_1()
                    .into_any_element()
                } else {
                    lead.py_4().into_any_element()
                };
                list = list.child(lead);
                if tree.nodes.is_empty() && shells.is_empty() {
                    list = list.child(line("No matching subagents or shells.", false, palette));
                }
                for (index, (child, owned)) in tree.nodes.iter().enumerate() {
                    let last = index + 1 == tree.nodes.len() && tree.root_shells.is_empty();
                    list = list.child(branch(self.agent(child, "tree"), palette, last));
                    for (i, shell) in owned.iter().enumerate() {
                        list = list.child(
                            div()
                                .ml(px(19.))
                                .pl(px(35.))
                                .relative()
                                .when(!last, |row| {
                                    row.child(
                                        div()
                                            .absolute()
                                            .left_0()
                                            .top_0()
                                            .bottom_0()
                                            .border_l_1()
                                            .border_color(rgb(palette.divider)),
                                    )
                                })
                                .child(branch(self.shell(shell), palette, i + 1 == owned.len())),
                        );
                    }
                }
                for (i, shell) in tree.root_shells.iter().enumerate() {
                    list = list.child(branch(
                        self.shell(shell),
                        palette,
                        i + 1 == tree.root_shells.len(),
                    ));
                }
                if !tree.other_shells.is_empty() {
                    list = list
                        .child(desk::stat_label("Owners outside the loaded list", palette))
                        .children(tree.other_shells.iter().map(|shell| self.shell(shell)));
                }
            }
            team::OpsView::Subagents | team::OpsView::Shells | team::OpsView::Running => {
                if self.ops.view != team::OpsView::Shells {
                    if running {
                        list = list.child(desk::stat_label(
                            &format!("Active subagents · {}", children.len()),
                            palette,
                        ));
                    }
                    if children.is_empty() {
                        list = list.child(line(
                            if self.data.children.is_empty() {
                                team::EMPTY
                            } else {
                                "No matching subagents."
                            },
                            false,
                            palette,
                        ));
                    }
                    list =
                        list.children(children.iter().map(|child| {
                            self.agent(child, if running { "running" } else { "team" })
                        }));
                }
                if self.ops.view != team::OpsView::Subagents {
                    if running {
                        list = list.child(desk::stat_label(
                            &format!("Running shells · {}", shells.len()),
                            palette,
                        ));
                    }
                    if shells.is_empty() {
                        list = list.child(line(
                            if self.data.shells.is_empty() {
                                "No shells reported for this family."
                            } else {
                                "No matching shells."
                            },
                            false,
                            palette,
                        ));
                    }
                    list = list.children(shells.iter().map(|shell| self.shell(shell)));
                }
            }
        }
        if let Read::Failed(error) = &self.page.state.team_shell_records {
            list = list.child(line(
                &format!("Shell details unavailable: {error}"),
                false,
                palette,
            ));
        }
        if self.data.unattributed_shells > 0 {
            list = list.child(line(
                &format!(
                    "{} shells have no reported owner.",
                    self.data.unattributed_shells
                ),
                false,
                palette,
            ));
        }
        if self.data.paging == Read::Loading {
            list = list.child(line("Reading more subagents…", false, palette));
        } else if let (Some(revision), Some(cursor)) = (self.revision, &self.data.next) {
            let more = Intent::MoreTeam {
                revision,
                master_id: self.data.session_id.clone(),
                cursor: cursor.clone(),
            };
            let send = self.page.submit.clone();
            list = list.child(desk::pill(
                "team-more".into(),
                "Load more subagents",
                Tone::Quiet,
                tokens::CONTROL_SMALL,
                palette,
                Rc::new(move || send(more.clone())),
            ));
        }
        if let Read::Failed(error) = &self.data.paging {
            list = list.child(line(error, false, palette));
        }
        list
    }

    fn agent(&self, child: &ui::TeamChild, prefix: &str) -> Div {
        let project = project(&self.page.state, self.data, &child.session_id);
        let owner = self
            .page
            .state
            .chat
            .session
            .as_ref()
            .map(|session| session.title.as_str())
            .unwrap_or_default();
        let mut facts = vec![team::model(child)];
        facts.extend(team::effort(child));
        if let Some(tokens) = child.tokens {
            facts.push(format!("{} tokens", team::count(tokens)));
        }
        let mut path = vec![machine(&self.page.state), owner.to_owned()];
        if let Some(group) = project {
            path.insert(0, group.name.clone());
        }
        let target = Target::Subagent(child.session_id.clone(), child.run);
        let stop = self
            .revision
            .filter(|rev| {
                self.page
                    .state
                    .team_controls
                    .can_request(self.data, *rev, &target)
            })
            .map(|revision| Intent::TeamControl {
                revision,
                master_id: self.data.session_id.clone(),
                target,
            });
        self.item(Item {
            key: format!("{prefix}-agent-detail-{}", child.session_id),
            detail: team::OpsDetail::Agent,
            id: &child.session_id,
            title: team::agent(child),
            summary: &child.title,
            path: path.join(" / "),
            facts: facts.join(" · "),
            status: &child.status,
            duration: child.created.map(|_| team::elapsed(child, self.now)),
            stop,
        })
    }

    fn shell(&self, shell: &ui::TeamShell) -> Div {
        let state = &self.page.state;
        let record = record(state, shell);
        let project = project(state, self.data, &shell.owner_session_id);
        let owner = record
            .and_then(|r| r.owner_agent.clone().or_else(|| r.owner_title.clone()))
            .unwrap_or_else(|| {
                team::shell_owner_label(
                    self.data,
                    state.chat.session.as_ref().map(|row| row.title.as_str()),
                    &shell.owner_session_id,
                )
            });
        let mut path = vec![machine(state), owner];
        if let Some(group) = project {
            path.insert(0, group.name.clone());
        }
        let mut facts = vec![shell.directory.clone()];
        if let Some(pid) = shell.pid {
            facts.push(format!("PID {pid}"));
        }
        if let Some(exit) = record.and_then(|r| r.exit) {
            facts.push(format!("Exit {exit}"));
        }
        let stop = self
            .revision
            .and_then(|revision| stop_shell(state, self.data, shell, revision));
        self.item(Item {
            key: format!("shell-open-output-{}", shell.id),
            detail: team::OpsDetail::Shell,
            id: &shell.id,
            title: record.map_or("Shell", |r| r.command.as_str()),
            summary: record.and_then(|r| r.shell.as_deref()).unwrap_or_default(),
            path: path.join(" / "),
            facts: facts.join(" · "),
            status: &shell.status,
            duration: record.and_then(|r| elapsed(r, self.now)),
            stop,
        })
    }

    fn item(&self, item: Item<'_>) -> Div {
        let palette = self.page.palette;
        let icon = if item.detail == team::OpsDetail::Agent {
            Icon::Bot
        } else {
            Icon::Terminal
        };
        let current = self
            .ops
            .detail
            .as_ref()
            .is_some_and(|(kind, id)| *kind == item.detail && id.as_deref() == Some(item.id));
        let status = team::state_label(item.status);
        let compact = self.ops.view == team::OpsView::Running;
        let text = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.ink))
                            .text_size(px(tokens::SECTION_HEADING.size))
                            .child(safe_text(item.title)),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(tokens::BODY.size))
                            .text_color(rgb(palette.secondary_ink))
                            .child(safe_text(item.summary)),
                    ),
            )
            .child(
                div()
                    .truncate()
                    .text_size(px(tokens::METADATA.size))
                    .text_color(rgb(palette.secondary_ink))
                    .child(safe_text(&item.path)),
            )
            .when(!compact, |col| {
                col.child(
                    div()
                        .truncate()
                        .font_family(MONO)
                        .text_size(px(tokens::METADATA.size))
                        .text_color(rgb(palette.secondary_ink))
                        .child(safe_text(&item.facts)),
                )
            });
        let body = div()
            .flex()
            .items_center()
            .w_full()
            .min_w_0()
            .gap_3()
            .child(
                div()
                    .size(px(38.))
                    .flex_none()
                    .rounded(px(tokens::RADIUS_BUBBLE))
                    .bg(rgb(palette.current))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icons::icon(
                        icon,
                        tokens::ICON_NAVIGATION,
                        palette.current_ink,
                    )),
            )
            .child(text)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap_1()
                    .child(desk::status_label(
                        &status,
                        state_status(item.status),
                        palette,
                    ))
                    .when_some(item.duration, |cell, value| {
                        cell.child(
                            div()
                                .font_family(MONO)
                                .text_size(px(tokens::METADATA.size))
                                .text_color(rgb(palette.secondary_ink))
                                .child(value),
                        )
                    }),
            );
        let select = self.selection.clone();
        let id = item.id.to_owned();
        let label = safe_text(&format!("{} · {} · {}", item.title, item.summary, status));
        let bounds = Rc::new(Cell::new(None));
        let mut navigation = self.navigation.borrow_mut();
        let focus = navigation
            .previous
            .remove(&item.key)
            .unwrap_or_else(|| self.cx.focus_handle().tab_stop(true));
        navigation.handles.insert(item.key.clone(), focus.clone());
        navigation.visible.push(RowFocus {
            handle: focus.clone(),
            bounds: bounds.clone(),
        });
        let opener = focus.clone();
        let action = action_button_with_context(
            item.key,
            body,
            label.clone(),
            Some(current),
            Rc::new(move |cx| {
                select.update(cx, |s, cx| {
                    s.return_focus = Some(opener.clone());
                    s.ops.detail = Some((item.detail, Some(id.clone())));
                    cx.notify();
                })
            }),
        )
        .track_focus(&focus)
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .px_1()
        .min_h(px(if compact { 66. } else { 87. }))
        .hover(move |style| crate::gpui_host::shell::raise(style, palette));
        let mut row = div()
            .on_children_prepainted(move |children, _, _| bounds.set(children.first().copied()))
            .flex()
            .items_center()
            .min_w_0()
            .gap_1()
            .py_1()
            .border_b_1()
            .border_color(rgb(palette.divider))
            .child(action);
        if let Some(intent) = item.stop {
            let send = self.page.submit.clone();
            row = row.child(
                action_button_with_body(
                    format!("team-stop-{}", item.id),
                    icons::icon(Icon::Stop, tokens::ICON_ROW, palette.danger_ink),
                    format!("Stop {label}"),
                    None,
                    Rc::new(move || send(intent.clone())),
                )
                .flex()
                .items_center()
                .justify_center()
                .flex_none()
                .size(px(tokens::CONTROL_SMALL))
                .hover(move |style| crate::gpui_host::shell::raise(style, palette)),
            );
        }
        row
    }
}

struct Item<'a> {
    key: String,
    detail: team::OpsDetail,
    id: &'a str,
    title: &'a str,
    summary: &'a str,
    path: String,
    facts: String,
    status: &'a str,
    duration: Option<String>,
    stop: Option<Intent>,
}
