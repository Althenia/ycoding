use super::*;
use crate::gpui_host::{Action as HostAction, evidence};

pub(super) mod lanes;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Zoom {
    Overview,
    Reading,
    Detail,
}

impl Zoom {
    pub(super) fn at(scale: f32) -> Self {
        if scale < 1. {
            Self::Overview
        } else if scale > 1. {
            Self::Detail
        } else {
            Self::Reading
        }
    }

    pub(super) fn lines(self) -> usize {
        match self {
            Self::Overview => 1,
            Self::Reading => 3,
            Self::Detail => 8,
        }
    }
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(in crate::gpui_host) enum Filter {
    #[default]
    All,
    Failed,
    Shells,
    Changes,
}

impl Filter {
    pub(super) fn apply(self, board: &mut atelier::Board) {
        if self == Self::All {
            return;
        }
        board.groups.retain(|group| {
            group.lanes.iter().any(|(lane, entries)| {
                *lane == Lane::Gate
                    || entries.iter().any(|entry| match (&entry.sheet, self) {
                        (Sheet::Shells { .. }, Self::Shells)
                        | (Sheet::Diff { .. }, Self::Changes) => true,
                        (Sheet::Agent, Self::Failed) => {
                            group.unit.as_ref().is_some_and(|unit| {
                                unit.status == Status::Failed
                                    || unit.recorded.iter().flat_map(|step| &step.parts).any(
                                        |part| match part {
                                            atelier::Recorded::Tool { status, .. } => {
                                                matches!(status.as_str(), "failed" | "error")
                                            }
                                            atelier::Recorded::Reply { status, .. } => {
                                                *status == Status::Failed
                                            }
                                            atelier::Recorded::Shell(_) => false,
                                        },
                                    )
                                    || unit.shells.iter().any(|shell| {
                                        matches!(shell.status.as_str(), "failed" | "error")
                                    })
                            })
                        }
                        (Sheet::Subagent(child), Self::Failed) => {
                            matches!(child.status.as_str(), "failed" | "lost")
                        }
                        _ => false,
                    })
            })
        });
        let prompts = board
            .groups
            .iter()
            .flat_map(|group| &group.lanes)
            .filter(|(lane, _)| *lane == Lane::Prompt)
            .flat_map(|(_, entries)| entries.iter().map(|entry| &entry.id))
            .collect::<HashSet<_>>();
        board
            .sequence
            .retain(|(from, to)| prompts.contains(from) && prompts.contains(to));
    }
}

pub(super) fn show_attempts(board: &mut atelier::Board, filter: Filter, active: Option<&str>) {
    for group in &mut board.groups {
        let Some(unit) = &group.unit else { continue };
        for placed in group.lanes.iter_mut().flat_map(|(_, entries)| entries) {
            let Sheet::Shells { shells, hidden } = &mut placed.sheet else {
                continue;
            };
            if *hidden == 0 {
                continue;
            }
            let mut earlier = unit.shells[..*hidden]
                .iter()
                .filter(|attempt| {
                    filter == Filter::Shells
                        || (filter == Filter::Failed
                            && matches!(attempt.status.as_str(), "failed" | "error"))
                        || active.is_some_and(|key| attempt.key() == key)
                })
                .cloned()
                .collect::<Vec<_>>();
            if !earlier.is_empty() {
                *hidden -= earlier.len();
                earlier.append(shells);
                *shells = earlier;
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::gpui_host) enum Scope {
    Prompt,
    Project,
}

#[derive(Default)]
pub(in crate::gpui_host) struct State {
    pub(super) scope: Option<Scope>,
    pub(super) group: Option<String>,
    pub(super) filter: Filter,
    pub(super) inspected: Option<String>,
    pub(super) hover: Rc<RefCell<Option<String>>>,
    origin: Option<(Option<String>, gpui::Point<Pixels>)>,
}

impl State {
    pub(in crate::gpui_host) fn select_scope(&mut self, scope: Scope) {
        self.scope = Some(scope);
        self.inspected = None;
        self.hover.borrow_mut().take();
    }

    pub(super) fn select_group(&mut self, id: String) {
        self.group = Some(id);
        self.scope = Some(Scope::Prompt);
        self.inspected = None;
        self.hover.borrow_mut().take();
    }

    pub(super) fn prune_selection(&mut self, units: &[atelier::Unit]) {
        if let Some(id) = self.group.as_deref()
            && !units.iter().any(|unit| unit.id == id)
        {
            self.group = None;
        }
    }
}

#[derive(Clone)]
pub(in crate::gpui_host) enum Action {
    Scope(Scope),
    Group(String),
    Filter(Filter),
    Inspect(String),
}

pub(super) fn active_sheet<'a>(group: &'a Canvas, key: &str) -> Option<&'a str> {
    group
        .lanes
        .iter()
        .flat_map(|(_, entries)| entries)
        .find(|placed| {
            placed.id == key
                || (matches!(placed.sheet, Sheet::Shells { .. })
                    && group
                        .unit
                        .as_ref()
                        .is_some_and(|unit| unit.shells.iter().any(|shell| shell.key() == key)))
        })
        .map(|placed| placed.id.as_str())
}

pub(super) fn highlighted(
    group: &Canvas,
    link: &atelier::Link,
    active: Option<&str>,
    session: Option<&str>,
) -> bool {
    let Some(active) = active else { return false };
    if link.from != active && link.to != active {
        return false;
    }
    let Some(unit) = &group.unit else {
        return false;
    };
    if link.tone == atelier::Tone::Pending {
        let owner = link.to.strip_prefix("subagent:").or(session);
        return group.lanes.iter().flat_map(|(_, entries)| entries).any(|placed| {
            placed.id == link.from && matches!(&placed.sheet, Sheet::Gate(gate) if owner == Some(gate.owner.as_str()))
        });
    }
    if let Some(child) = link.to.strip_prefix("subagent:") {
        return unit.tool_children.iter().any(|id| id == child);
    }
    !link.from.starts_with("prompt:")
        || (unit.steps > 0 && (unit.prompt.is_some() || !unit.attachments.is_empty()))
}

impl Desktop {
    pub(in crate::gpui_host) fn board_action(&mut self, action: Action) {
        if self.atelier_view != View::Canvas || !self.atelier_workspace() {
            return;
        }
        match action {
            Action::Scope(scope) => self.board.select_scope(scope),
            Action::Group(id) => self.board.select_group(id),
            Action::Filter(filter) if filter != self.board.filter => {
                self.board.hover.borrow_mut().take();
                let mut anchor = self.atelier_board_anchor.borrow_mut();
                if filter == Filter::All {
                    if let Some((prior, offset)) = self.board.origin.take() {
                        *anchor = prior;
                        self.atelier_scroll.set_offset(offset);
                    }
                } else {
                    let prior = anchor.take();
                    self.board
                        .origin
                        .get_or_insert((prior, self.atelier_scroll.offset()));
                    self.atelier_scroll.set_offset(point(px(0.), px(0.)));
                }
                self.board.filter = filter;
            }
            Action::Inspect(id) if self.atelier_sheets.contains_key(&id) => {
                self.board.inspected = (self.board.inspected.as_ref() != Some(&id)).then_some(id);
            }
            _ => {}
        }
    }

    pub(super) fn board_prompt<'a>(&self, units: &'a [atelier::Unit]) -> Option<&'a atelier::Unit> {
        lanes::selected_prompt(units, self.board.group.as_deref(), self.board.scope)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn board_lanes_view(
        &self,
        state: &ui::State,
        units: &[atelier::Unit],
        board: &atelier::Board,
        unit: &atelier::Unit,
        palette: ShellPalette,
        chips: Option<AnyElement>,
        available_width: f32,
        zoom: Zoom,
    ) -> AnyElement {
        lanes::render(
            self,
            state,
            units,
            board,
            unit,
            palette,
            chips,
            available_width,
            zoom,
        )
    }

    pub(super) fn board_chips(
        &self,
        units: &[atelier::Unit],
        shown: &str,
        palette: ShellPalette,
    ) -> Option<AnyElement> {
        let choices = units
            .iter()
            .filter(|unit| !unit.blocks.is_empty())
            .collect::<Vec<_>>();
        (choices.len() > 1).then(|| {
            div()
                .flex()
                .flex_wrap()
                .gap_1()
                .scene_probe("board-prompt-picker")
                .children(choices.into_iter().map(|unit| {
                    let title =
                        crate::timeline::first_line(unit.prompt.as_deref().unwrap_or("Prompt"), 36);
                    shell::text_action(
                        self.button(
                            format!("board-group-{}", unit.id),
                            title.clone(),
                            Some(unit.id == shown),
                            HostAction::Board(Action::Group(unit.id.clone())),
                        )
                        .aria_label(format!("Show prompt: {title}")),
                        palette,
                    )
                }))
                .into_any_element()
        })
    }

    pub(super) fn board_controls(&self, palette: ShellPalette, prompt_shown: bool) -> Div {
        let mut controls = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap_1()
            .flex_1()
            .min_w_0()
            .scene_probe("board-filters");
        for (id, label, scope) in [
            ("board-scope-prompt", "Prompt", Scope::Prompt),
            ("board-scope-project", "Project", Scope::Project),
        ] {
            let active = (scope == Scope::Prompt) == prompt_shown;
            controls = controls.child(shell::text_action(
                self.button(
                    id,
                    label,
                    Some(active),
                    HostAction::Board(Action::Scope(scope)),
                )
                .aria_label(format!("Board scope: {label}"))
                .when(active, |button| button.scene_probe("board-scope-active")),
                palette,
            ));
        }
        for (id, label, filter) in [
            ("board-all", "All", Filter::All),
            ("board-failed", "Failed", Filter::Failed),
            ("board-shells", "Shell runs", Filter::Shells),
            ("board-changes", "Changes", Filter::Changes),
        ] {
            let current = self.board.filter == filter;
            controls = controls.child(
                shell::text_action(
                    self.button(
                        id,
                        label,
                        Some(current),
                        HostAction::Board(Action::Filter(filter)),
                    )
                    .aria_label(format!("Filter Board: {label}")),
                    palette,
                )
                .when(!current, |button| {
                    button.text_color(rgb(palette.secondary_ink))
                }),
            );
        }
        let count = self.evidence.picks.len();
        if count == 2 {
            controls = controls.child(
                shell::text_action(
                    self.button(
                        "board-compare",
                        "Compare 2",
                        None,
                        HostAction::Evidence(evidence::Action::ComparePicks),
                    ),
                    palette,
                )
                .font_weight(gpui::FontWeight::SEMIBOLD),
            );
        } else if count == 1 {
            controls = controls.child(kicker("1 selected", palette).px_2());
        }
        if count > 0 {
            controls = controls.child(shell::text_action(
                self.button(
                    "board-clear",
                    "Clear",
                    None,
                    HostAction::Evidence(evidence::Action::ClearPicks),
                )
                .aria_label("Clear selected shell runs"),
                palette,
            ));
        }
        controls
    }

    pub(super) fn board_attempt(
        &self,
        attempt: &atelier::Shell,
        zoom: Zoom,
        palette: ShellPalette,
    ) -> Div {
        let key = attempt.key();
        let picked = self.evidence.picks.contains(&key);
        let selected = self.evidence.selected.as_ref() == Some(&key);
        let name = view::safe_text(&attempt.title);
        let preview = attempt.command_preview.as_deref().map(view::safe_text);
        let outcome = view::safe_text(&attempt.status);
        let label = format!(
            "{name}, {outcome}{}",
            attempt
                .summary
                .as_ref()
                .map(|summary| format!(", {}", view::safe_text(summary)))
                .unwrap_or_default()
        );
        let ink = match attempt.status.as_str() {
            "completed" => palette.success_ink,
            "failed" | "error" => palette.danger_ink,
            "running" => palette.current_ink,
            _ => palette.secondary_ink,
        };
        let body = column()
            .flex_1()
            .min_w_0()
            .gap_0()
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .min_h(px(tokens::CONTROL_DENSE))
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(palette.ink))
                            .child(name),
                    )
                    .child(
                        kicker(outcome, palette)
                            .scene_probe(&format!("outcome-{}", attempt.part))
                            .flex_none()
                            .text_color(rgb(ink)),
                    ),
            )
            .when(zoom != Zoom::Overview, |body| {
                let detail = preview
                    .into_iter()
                    .chain(attempt.summary.as_deref().map(view::safe_text))
                    .collect::<Vec<_>>()
                    .join(" · ");
                body.when(!detail.is_empty(), |body| {
                    body.child(kicker(detail, palette))
                })
            });
        let body = if zoom == Zoom::Detail
            && let Some(excerpt) = self.attempt_excerpt(attempt)
        {
            body.child(
                shell::mono()
                    .text_color(rgb(palette.secondary_ink))
                    .text_size(px(11.))
                    .line_clamp(3)
                    .text_ellipsis()
                    .child(excerpt),
            )
        } else {
            body
        };
        let tx = self.sender.clone();
        let target = key.clone();
        let inspect = gpui_view::action_button_with_body(
            format!("attempt-{}", attempt.part),
            body,
            format!("Inspect {label} in Focus"),
            None,
            Rc::new(move || {
                let _ = tx.try_send(HostAction::Evidence(evidence::Action::Inspect(
                    target.clone(),
                )));
            }),
        )
        .when_some(self.atelier_sheets.get(&key), |button, handle| {
            button.track_focus(handle)
        });
        let mut row = div()
            .flex()
            .items_start()
            .min_w_0()
            .gap_1()
            .rounded(px(6.))
            .bg(rgb(if selected || picked {
                palette.current
            } else {
                palette.recess
            }))
            .child(
                shell::text_action(inspect, palette)
                    .items_start()
                    .flex_1()
                    .min_w_0()
                    .pb_1(),
            );
        if matches!(attempt.status.as_str(), "failed" | "error" | "completed") {
            let id = format!("pick-{}", attempt.part);
            let pick = if picked || self.evidence.picks.len() < 2 {
                let verb = if picked { "Remove" } else { "Select" };
                shell::text_action(
                    self.button(
                        id,
                        verb,
                        Some(picked),
                        HostAction::Evidence(evidence::Action::Pick(key)),
                    )
                    .aria_label(format!("{verb} {label} for comparison")),
                    palette,
                )
            } else {
                gpui_view::disabled_button(id, "Select", "Select up to two shell runs".into())
            };
            row = row.child(
                pick.flex_none()
                    .min_h(px(tokens::CONTROL_DENSE + 2.))
                    .text_size(px(12.)),
            );
        }
        row
    }

    fn attempt_excerpt(&self, attempt: &atelier::Shell) -> Option<String> {
        let message = view::displayable(&self.state.chat.transcript, &self.state.connection)?
            .iter()
            .find(|message| message.id == attempt.message)?;
        match atelier::Attempt::find(std::slice::from_ref(message), &attempt.key())?.part {
            ui::MessagePart::Tool {
                id, content, error, ..
            } if id == &attempt.part => {
                let text = error
                    .as_ref()
                    .map(|error| error.message.as_str())
                    .or_else(|| {
                        content
                            .iter()
                            .find(|line| !line.trim().is_empty())
                            .map(String::as_str)
                    })?;
                Some(view::safe_text(text).chars().take(256).collect())
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> atelier::Board {
        let prompt = |id: &str, created| ui::Message {
            id: id.into(),
            created,
            streaming: false,
            author: "You".into(),
            text: "Check the ledger".into(),
            from_user: true,
            delivery: ui::DeliveryStatus::Read,
            parts: vec![],
            rating: None,
        };
        let reply = ui::Message {
            from_user: false,
            author: "build".into(),
            parts: ["attempt", "retry", "last"]
                .map(|id| ui::MessagePart::Tool {
                    id: id.into(),
                    name: "shell".into(),
                    status: "completed".into(),
                    input: "{}".into(),
                    content: vec![],
                    executed: Some(true),
                    time: ui::ToolTime::default(),
                    structured: Some(
                        serde_json::json!({"exit": i32::from(id == "attempt")}).to_string(),
                    ),
                    result: None,
                    error: None,
                })
                .to_vec(),
            ..prompt("reply", 3)
        };
        let units = atelier::units(
            &[prompt("a", 1), reply, prompt("b", 4), prompt("c", 5)],
            false,
        );
        atelier::board(&atelier::Input {
            session: Some("root"),
            units: &units,
            children: &[ui::TeamChild {
                session_id: "nearby".into(),
                created: Some(2),
                ..Default::default()
            }],
            gates: vec![Gate {
                key: "waiting".into(),
                kind: "Permission",
                title: "Review".into(),
                owner: "root".into(),
            }],
            origins: None,
            older_history: false,
            picked: None,
            live: None,
        })
    }

    #[test]
    fn failed_filter_keeps_the_gate_without_fabricating_a_chronological_link() {
        let mut board = model();
        Filter::Failed.apply(&mut board);
        assert_eq!(board.groups.len(), 2);
        assert_eq!(board.groups[0].unit.as_ref().unwrap().id, "a");
        assert!(
            board.groups[1]
                .lanes
                .iter()
                .any(|(lane, _)| *lane == Lane::Gate)
        );
        assert!(board.sequence.is_empty());
        Filter::Changes.apply(&mut board);
        assert_eq!(board.groups.len(), 1);
        assert!(board.groups[0].latest);
    }

    #[test]
    fn highlights_follow_exact_attempts_and_not_time_proximity_or_transitive_links() {
        let board = model();
        let group = &board.groups[0];
        let key = group.unit.as_ref().unwrap().shells[0].key();
        let active = active_sheet(group, &key).unwrap();
        assert_eq!(active, "shell:a");
        let incident = |id| {
            group
                .links
                .iter()
                .filter(|link| highlighted(group, link, Some(id), Some("root")))
                .map(|link| link.to.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(incident(active), ["shell:a"]);
        assert_eq!(incident("agent:a"), ["agent:a", "shell:a"]);
        assert!(incident("subagent:nearby").is_empty());
        assert!(active_sheet(group, "shell:another:attempt").is_none());
    }

    #[test]
    fn earlier_attempts_reappear_by_recorded_key_not_by_command_or_position() {
        let mut board = model();
        let key = board.groups[0].unit.as_ref().unwrap().shells[0].key();
        let visible = |board: &atelier::Board| {
            board.groups[0]
                .lanes
                .iter()
                .flat_map(|(_, entries)| entries)
                .find_map(|entry| match &entry.sheet {
                    Sheet::Shells { shells, .. } => Some(
                        shells
                            .iter()
                            .map(|shell| shell.part.clone())
                            .collect::<Vec<_>>(),
                    ),
                    _ => None,
                })
                .unwrap()
        };
        show_attempts(&mut board, Filter::All, None);
        assert_eq!(visible(&board), ["retry", "last"]);
        show_attempts(&mut board, Filter::All, Some(&key));
        assert_eq!(visible(&board), ["attempt", "retry", "last"]);
        let mut board = model();
        show_attempts(&mut board, Filter::Failed, None);
        assert_eq!(visible(&board), ["attempt", "retry", "last"]);
    }

    #[test]
    fn zoom_levels_change_the_amount_of_recorded_detail() {
        assert_eq!(Zoom::at(0.85).lines(), 1);
        assert_eq!(Zoom::at(1.).lines(), 3);
        assert_eq!(Zoom::at(1.15).lines(), 8);
        assert_eq!(Zoom::at(1.30).lines(), 8);
    }

    #[test]
    fn scope_and_group_selection_clear_stale_inspection_and_prune_missing_units() {
        let mut state = State {
            scope: Some(Scope::Project),
            group: Some("stale".into()),
            inspected: Some("agent:stale".into()),
            ..Default::default()
        };
        *state.hover.borrow_mut() = Some("shell:stale".into());

        state.select_group("a".into());
        assert_eq!(state.scope, Some(Scope::Prompt));
        assert_eq!(state.group.as_deref(), Some("a"));
        assert_eq!(state.inspected, None);
        assert_eq!(*state.hover.borrow(), None);

        state.inspected = Some("agent:a".into());
        *state.hover.borrow_mut() = Some("prompt:a".into());
        state.select_scope(Scope::Project);
        assert_eq!(state.scope, Some(Scope::Project));
        assert_eq!(state.inspected, None);
        assert_eq!(*state.hover.borrow(), None);

        let board = model();
        let units = board
            .groups
            .iter()
            .filter_map(|group| group.unit.clone())
            .collect::<Vec<_>>();
        state.group = Some("removed".into());
        state.prune_selection(&units);
        assert_eq!(state.group, None);
    }
}
