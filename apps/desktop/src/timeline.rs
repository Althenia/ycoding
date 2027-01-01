use crate::{
    atelier::{Canvas, Recorded, Sheet, Status, Unit},
    team,
    ui::TeamChild,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Done,
    Running,
    Waiting,
    Paused,
    Failed,
    Interrupted,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event {
    Prompt,
    Fork,
    Tool,
    Artifact,
    Gate,
    Merge,
    Cap,
    Reply,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Row {
    pub unit: String,
    pub gate_owner: Option<String>,
    pub artifact: Option<usize>,
    pub shell_part: Option<String>,
    pub key: String,
    pub lane: usize,
    pub event: Event,
    pub offset: Option<u64>,
    pub kicker: String,
    pub title: String,
    pub summary: Option<String>,
    pub state: Option<State>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Lane {
    pub title: String,
    pub state: State,
    pub fork: usize,
    pub end: Option<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Timeline {
    pub running: bool,
    pub lanes: Vec<Lane>,
    pub rows: Vec<Row>,
}

impl Timeline {
    pub fn filtered(mut self, include: impl Fn(usize, &Row) -> bool) -> Self {
        let mut positions = Vec::with_capacity(self.rows.len());
        let mut next = 0;
        let mut latest_visible = false;
        self.rows.retain(|row| {
            let keep = row.event == Event::Gate || include(positions.len(), row);
            positions.push(keep.then_some(next));
            next += usize::from(keep);
            if row.lane == 0 && row.event != Event::Gate {
                latest_visible = keep;
            }
            keep
        });
        self.running &= latest_visible;
        self.lanes.retain_mut(|lane| {
            let Some(fork) = positions[lane.fork] else {
                return false;
            };
            lane.fork = fork;
            lane.end = lane.end.and_then(|end| positions[end]);
            true
        });
        self
    }
}

fn state_of(status: Status) -> State {
    match status {
        Status::Running => State::Running,
        Status::Done => State::Done,
        Status::Failed => State::Failed,
        Status::Interrupted => State::Interrupted,
    }
}

fn child_state(status: &str) -> State {
    match status {
        "waiting" => State::Waiting,
        "paused" => State::Paused,
        "streaming" | "active" | "busy" | "pending" | "queued" => State::Running,
        status if team::is_child_active(status) => State::Running,
        "failed" | "error" | "errored" | "lost" => State::Failed,
        "interrupted" | "cancelled" | "canceled" | "stopped" => State::Interrupted,
        _ => State::Done,
    }
}

pub(crate) fn first_line(text: &str, limit: usize) -> String {
    let line = text.lines().find(|line| !line.trim().is_empty());
    let line = line.unwrap_or_default().trim();
    let mut shown: String = line.chars().take(limit).collect();
    if line.chars().count() > limit {
        shown.push('…');
    }
    shown
}

fn title_of(unit: &Unit) -> String {
    unit.prompt
        .as_deref()
        .map_or_else(|| "Continued work".into(), |prompt| first_line(prompt, 48))
}

pub fn offset_label(ms: u64) -> String {
    let seconds = ms / 1000;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("+{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("+{minutes}:{seconds:02}")
    }
}

struct Pending {
    sort: u64,
    row: Row,
}

fn pill(state: State) -> &'static str {
    match state {
        State::Done => "Done",
        State::Running => "Running",
        State::Waiting => "Needs you",
        State::Paused => "Paused",
        State::Failed => "Failed",
        State::Interrupted => "Interrupted",
    }
}

pub fn pill_label(state: State) -> &'static str {
    pill(state)
}

fn child_title(child: &TeamChild) -> String {
    let title = first_line(&child.title, 56);
    if title.is_empty() {
        child.agent.clone().unwrap_or_else(|| "Subagent".into())
    } else {
        title
    }
}

pub fn history(groups: &[Canvas]) -> Timeline {
    let mut result = Timeline {
        running: false,
        lanes: Vec::new(),
        rows: Vec::new(),
    };
    for group in groups {
        let mut line = timeline(group);
        let start = result.rows.len();
        for lane in &mut line.lanes {
            lane.fork += start;
            lane.end = lane.end.map(|end| start + end);
        }
        result.running = line.running;
        result.rows.extend(line.rows);
        result.lanes.extend(line.lanes);
    }
    result
}

pub fn timeline(canvas: &Canvas) -> Timeline {
    let Some(unit) = canvas.unit.as_ref() else {
        return Timeline {
            running: false,
            lanes: Vec::new(),
            rows: Vec::new(),
        };
    };
    let relative = |at: Option<u64>| {
        at.filter(|at| *at >= unit.started)
            .map(|at| at - unit.started)
    };
    let placed = canvas.lanes.iter().flat_map(|(_, placed)| placed);
    let children = placed
        .clone()
        .filter_map(|placed| match &placed.sheet {
            Sheet::Subagent(child) => Some(child.as_ref()),
            _ => None,
        })
        .collect::<Vec<&TeamChild>>();
    let mut rows: Vec<Pending> = Vec::new();
    let mut previous = 0;
    let mut push = |rows: &mut Vec<Pending>, offset: Option<u64>, row: Row| {
        let sort = if row.lane == 0 {
            previous = previous.max(offset.unwrap_or_default());
            previous
        } else {
            offset.unwrap_or(previous)
        };
        rows.push(Pending {
            sort,
            row: Row { offset, ..row },
        });
    };
    let base = |key: String, lane: usize, event: Event, kicker: &str, title: String| Row {
        unit: unit.id.clone(),
        gate_owner: None,
        artifact: None,
        shell_part: None,
        key,
        lane,
        event,
        offset: None,
        kicker: kicker.into(),
        title,
        summary: None,
        state: None,
    };
    push(
        &mut rows,
        Some(0),
        Row {
            summary: (!unit.attachments.is_empty()).then(|| {
                let count = unit.attachments.len();
                format!("{count} attachment{}", if count == 1 { "" } else { "s" })
            }),
            ..base(
                format!("prompt:{}", unit.id),
                0,
                Event::Prompt,
                "Prompt",
                title_of(unit),
            )
        },
    );
    let mut forks = children.iter().enumerate().collect::<Vec<_>>();
    forks.sort_by_key(|(_, child)| child.created.unwrap_or(u64::MAX));
    for (lane, child) in &forks {
        let state = child_state(&child.status);
        push(
            &mut rows,
            relative(child.created),
            Row {
                summary: child.progress.as_deref().map(|text| first_line(text, 80)),
                state: Some(state),
                ..base(
                    format!("child:{}", child.session_id),
                    lane + 1,
                    Event::Fork,
                    &format!(
                        "Subagent{}",
                        child
                            .agent
                            .as_deref()
                            .map(|agent| format!(" · {agent}"))
                            .unwrap_or_default()
                    ),
                    child_title(child),
                )
            },
        );
    }
    let diff = placed.clone().find_map(|placed| match &placed.sheet {
        Sheet::Diff { files, .. } => Some((&placed.id, files)),
        _ => None,
    });
    let mut steps = unit.recorded.iter().peekable();
    for (message_index, message) in unit.message_ids.iter().enumerate() {
        let step = steps.next_if(|step| step.message == message_index);
        let end = relative(step.and_then(|step| step.completed));
        if let Some(step) = step {
            for (index, part) in step.parts.iter().enumerate() {
                let (at, row) = match part {
                    Recorded::Shell(index) => {
                        let shell = &unit.shells[*index];
                        (
                            relative(shell.started),
                            Row {
                                shell_part: Some(shell.part.clone()),
                                state: Some(child_state(&shell.status)),
                                summary: shell.summary.clone(),
                                ..base(
                                    shell.key(),
                                    0,
                                    Event::Tool,
                                    &format!("Shell {:02}", index + 1),
                                    shell.title.clone(),
                                )
                            },
                        )
                    }
                    Recorded::Tool {
                        key,
                        title,
                        status,
                        started,
                        duration,
                    } => (
                        relative(*started),
                        Row {
                            state: Some(child_state(status)),
                            summary: duration.clone(),
                            ..base(key.clone(), 0, Event::Tool, "Tool", title.clone())
                        },
                    ),
                    Recorded::Reply {
                        ordinal,
                        title,
                        status,
                    } => {
                        let kind = if step.shortened {
                            "Shortened reply"
                        } else {
                            "Reply"
                        };
                        let kicker = step
                            .agent
                            .as_ref()
                            .map_or_else(|| kind.into(), |agent| format!("{kind} · {agent}"));
                        (
                            if index + 1 == step.parts.len() {
                                end
                            } else {
                                None
                            },
                            Row {
                                summary: Some(format!(
                                    "{} step{} · {} tool{}",
                                    unit.steps,
                                    if unit.steps == 1 { "" } else { "s" },
                                    unit.tools,
                                    if unit.tools == 1 { "" } else { "s" }
                                )),
                                state: Some(state_of(*status)),
                                ..base(
                                    format!("reply:{message}:{ordinal}"),
                                    0,
                                    Event::Reply,
                                    &kicker,
                                    title.clone(),
                                )
                            },
                        )
                    }
                };
                push(&mut rows, at, row);
            }
        }
        if let Some((id, files)) = diff {
            for (index, file) in files
                .iter()
                .enumerate()
                .filter(|(_, f)| &f.message == message)
            {
                push(
                    &mut rows,
                    end,
                    Row {
                        artifact: Some(index),
                        state: Some(State::Done),
                        summary: Some(format!("+{} −{}", file.additions, file.deletions)),
                        ..base(
                            id.clone(),
                            0,
                            Event::Artifact,
                            "Changed file",
                            file.path.clone(),
                        )
                    },
                );
            }
        }
    }
    let mut merges = forks
        .iter()
        .filter(|(_, child)| {
            !matches!(
                child_state(&child.status),
                State::Running | State::Waiting | State::Paused
            )
        })
        .collect::<Vec<_>>();
    merges.sort_by_key(|(_, child)| child.updated.unwrap_or(u64::MAX));
    for (lane, child) in merges {
        let state = child_state(&child.status);
        let created = relative(child.created);
        let ended = relative(child.updated).map(|ended| ended.max(created.unwrap_or(0)));
        let took = created.zip(ended).map(|(from, to)| to - from);
        push(
            &mut rows,
            ended,
            Row {
                summary: took
                    .filter(|took| *took > 0)
                    .map(|took| format!("took {}", team::duration(took))),
                state: Some(state),
                ..base(
                    format!("child:{}", child.session_id),
                    lane + 1,
                    if state == State::Done {
                        Event::Merge
                    } else {
                        Event::Cap
                    },
                    match state {
                        State::Failed => "Subagent failed",
                        State::Interrupted => "Subagent interrupted",
                        _ => "Merged",
                    },
                    child_title(child),
                )
            },
        );
    }
    rows.sort_by_key(|pending| pending.sort);
    let mut rows = rows
        .into_iter()
        .map(|pending| pending.row)
        .collect::<Vec<_>>();
    let push =
        |rows: &mut Vec<Row>, offset: Option<u64>, row: Row| rows.push(Row { offset, ..row });
    for placed in placed.clone() {
        match &placed.sheet {
            Sheet::Diff { hidden, .. } => {
                if *hidden > 0 {
                    push(
                        &mut rows,
                        None,
                        base(
                            placed.id.clone(),
                            0,
                            Event::Artifact,
                            "Changed files",
                            format!("{hidden} more"),
                        ),
                    );
                }
            }
            Sheet::More(count) => push(
                &mut rows,
                None,
                base(
                    format!("agent:{}", unit.id),
                    0,
                    Event::Tool,
                    "Subagents",
                    format!("{count} more not shown"),
                ),
            ),
            _ => {}
        }
    }
    for placed in placed {
        if let Sheet::Gate(gate) = &placed.sheet {
            let lane = children
                .iter()
                .position(|child| child.session_id == gate.owner)
                .map_or(0, |lane| lane + 1);
            push(
                &mut rows,
                None,
                Row {
                    gate_owner: Some(gate.owner.clone()),
                    summary: Some(gate.kind.into()),
                    state: Some(State::Waiting),
                    ..base(
                        placed.id.clone(),
                        lane,
                        Event::Gate,
                        "Needs you",
                        first_line(&gate.title, 72),
                    )
                },
            );
        }
    }
    let lanes = forks
        .iter()
        .map(|(_, child)| {
            let id = format!("child:{}", child.session_id);
            let fork = rows
                .iter()
                .position(|row| row.key == id && row.event == Event::Fork)
                .unwrap_or(0);
            Lane {
                title: child_title(child),
                state: child_state(&child.status),
                fork,
                end: rows.iter().position(|row| {
                    row.key == id && matches!(row.event, Event::Merge | Event::Cap)
                }),
            }
        })
        .collect::<Vec<_>>();
    let mut ordered = vec![None; children.len()];
    for ((lane, _), span) in forks.iter().zip(lanes) {
        ordered[*lane] = Some(span);
    }
    Timeline {
        running: unit.status == Status::Running,
        lanes: ordered.into_iter().flatten().collect(),
        rows,
    }
}

pub fn lane_count(timeline: &Timeline) -> usize {
    1 + timeline
        .rows
        .iter()
        .map(|row| row.lane)
        .max()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        atelier::{self, Gate, Input},
        ui::{Message, MessagePart, ToolTime},
    };

    fn message(
        id: &str,
        from_user: bool,
        text: &str,
        created: u64,
        parts: Vec<MessagePart>,
    ) -> Message {
        Message {
            id: id.into(),
            created,
            streaming: false,
            author: if from_user {
                "You".into()
            } else {
                "build".into()
            },
            text: text.into(),
            from_user,
            delivery: crate::ui::DeliveryStatus::Read,
            parts,
            rating: None,
        }
    }

    fn subagent(child: &str) -> MessagePart {
        MessagePart::Tool {
            id: format!("part_{child}"),
            name: "subagent".into(),
            status: "completed".into(),
            input: "{}".into(),
            content: Vec::new(),
            executed: None,
            time: ToolTime::default(),
            structured: Some(format!(r#"{{"sessionID":"{child}"}}"#)),
            result: None,
            error: None,
        }
    }

    fn shell(command: &str, at: Option<u64>) -> MessagePart {
        MessagePart::Tool {
            id: format!("part_{command}"),
            name: "shell".into(),
            status: "completed".into(),
            input: crate::workspace::display_tool_input(
                "shell",
                &serde_json::json!({"command":command}),
            ),
            content: Vec::new(),
            executed: None,
            time: ToolTime {
                created: at,
                ..Default::default()
            },
            structured: None,
            result: None,
            error: None,
        }
    }

    fn child(id: &str, status: &str, created: u64, updated: u64) -> TeamChild {
        TeamChild {
            session_id: id.into(),
            title: format!("Child {id}"),
            status: status.into(),
            agent: Some("explore".into()),
            created: Some(created),
            updated: Some(updated),
            progress: Some("Working".into()),
            ..Default::default()
        }
    }

    fn compose(
        gates: Vec<Gate>,
        picked: Option<usize>,
        children: &[TeamChild],
    ) -> (Timeline, Vec<Unit>) {
        let messages = vec![
            message("u1", true, "First prompt", 1_000, Vec::new()),
            message("a1", false, "First answer", 9_000, Vec::new()),
            message("u2", true, "Second prompt", 100_000, Vec::new()),
            message(
                "a2",
                false,
                "Second answer",
                160_000,
                vec![
                    subagent("done"),
                    subagent("live"),
                    shell("cargo test", Some(130_000)),
                ],
            ),
        ];
        let units = atelier::units(&messages, true);
        let canvas = atelier::canvas(&Input {
            session: Some("ses"),
            units: &units,
            children,
            origins: None,
            gates,
            older_history: false,
            picked,
            live: None,
        });
        (timeline(&canvas), units)
    }

    #[test]
    fn failed_board_attempt_survives_history_expansion_beside_its_prior_success() {
        let attempt = |id: &str, at, exit| {
            let mut part = shell("cargo test ledger", Some(at));
            if let MessagePart::Tool {
                id: key,
                structured,
                content,
                ..
            } = &mut part
            {
                *key = id.into();
                *structured = Some(serde_json::json!({"exit":exit}).to_string());
                content.push(
                    if exit == 0 {
                        "ledger passed"
                    } else {
                        "ledger failed: expected 3, got 2"
                    }
                    .into(),
                );
            }
            part
        };
        let projection = |parts| {
            let units = atelier::units(
                &[
                    message("prompt", true, "Check the ledger", 10, vec![]),
                    message("reply", false, "", 80, parts),
                ],
                false,
            );
            let board = atelier::board(&Input {
                session: Some("review"),
                units: &units,
                children: &[],
                origins: None,
                gates: vec![],
                older_history: false,
                picked: None,
                live: None,
            });
            history(&board.groups)
        };
        let initial = projection(vec![attempt("passed", 30, 0), attempt("failed", 60, 1)]);
        let failed = initial
            .rows
            .iter()
            .find(|row| row.state == Some(State::Failed))
            .unwrap();
        assert_eq!(failed.summary.as_deref(), Some("exit 1"));
        let refreshed = projection(vec![
            attempt("setup", 20, 0),
            attempt("passed", 30, 0),
            attempt("failed", 60, 1),
        ]);
        let reselected = refreshed
            .rows
            .iter()
            .find(|row| row.key == failed.key)
            .unwrap();
        assert_eq!(
            reselected.state,
            Some(State::Failed),
            "selection moved from the failed check to a prior success"
        );
        assert_eq!(reselected.offset, Some(50));
    }

    fn children() -> Vec<TeamChild> {
        vec![
            child("done", "completed", 110_000, 140_000),
            child("live", "running", 120_000, 150_000),
        ]
    }

    #[test]
    fn filtering_remaps_lane_endpoints_and_retains_the_reported_gate_owner() {
        let (line, _) = compose(
            vec![Gate {
                key: "request".into(),
                kind: "Permission",
                title: "Read the manifest".into(),
                owner: "live".into(),
            }],
            None,
            &children(),
        );
        let filtered = line.filtered(|_, row| row.key == "child:done");
        assert_eq!(filtered.lanes.len(), 1);
        assert_eq!(filtered.lanes[0].fork, 0);
        assert_eq!(filtered.lanes[0].end, Some(1));
        assert_eq!(filtered.rows.len(), 3);
        assert_eq!(filtered.rows[0].event, Event::Fork);
        assert_eq!(filtered.rows[1].event, Event::Merge);
        assert_eq!(filtered.rows[2].event, Event::Gate);
        assert_eq!(filtered.rows[2].gate_owner.as_deref(), Some("live"));
        assert_eq!(filtered.rows[2].state, Some(State::Waiting));
        assert!(!filtered.running);
    }

    #[test]
    fn subagents_fork_as_lanes_and_finished_lanes_merge_back_while_running_lanes_stay_open() {
        let (line, _) = compose(Vec::new(), None, &children());
        assert_eq!(line.lanes.len(), 2);
        let done = line
            .lanes
            .iter()
            .find(|lane| lane.title.contains("done"))
            .unwrap();
        let live = line
            .lanes
            .iter()
            .find(|lane| lane.title.contains("live"))
            .unwrap();
        assert_eq!(done.state, State::Done);
        assert_eq!(live.state, State::Running);
        let merged = done.end.expect("a finished lane merges back");
        assert!(merged > done.fork);
        assert_eq!(line.rows[merged].event, Event::Merge);
        assert_eq!(line.rows[done.fork].event, Event::Fork);
        assert_eq!(live.end, None, "a running lane has no merge");
        assert!(line.running);
    }

    #[test]
    fn a_failed_subagent_lane_ends_in_a_cap_instead_of_a_merge() {
        let kids = vec![
            child("done", "failed", 110_000, 140_000),
            child("live", "running", 120_000, 150_000),
        ];
        let (line, _) = compose(Vec::new(), None, &kids);
        let failed = line
            .lanes
            .iter()
            .find(|lane| lane.title.contains("done"))
            .unwrap();
        assert_eq!(line.rows[failed.end.unwrap()].event, Event::Cap);
    }

    #[test]
    fn incomplete_children_never_report_a_successful_merge() {
        for (status, expected, end) in [
            ("starting", State::Running, None),
            ("supervising", State::Running, None),
            ("waiting", State::Waiting, None),
            ("cancelling", State::Running, None),
            ("lost", State::Failed, Some(Event::Cap)),
            ("cancelled", State::Interrupted, Some(Event::Cap)),
        ] {
            let (line, _) = compose(Vec::new(), None, &[child("live", status, 120_000, 150_000)]);
            let lane = line
                .lanes
                .iter()
                .find(|lane| lane.title.contains("live"))
                .unwrap();
            assert_eq!(lane.state, expected, "{status}");
            assert_eq!(
                lane.end.map(|index| line.rows[index].event),
                end,
                "{status}"
            );
        }
        let (line, _) = compose(
            Vec::new(),
            None,
            &[child("paused", "paused", 120_000, 150_000)],
        );
        let lane = line
            .lanes
            .iter()
            .find(|lane| lane.title.contains("paused"))
            .unwrap();
        assert_ne!(lane.state, State::Done, "paused");
        assert_eq!(lane.end, None, "paused");
        assert_eq!(pill_label(lane.state), "Paused", "paused");
    }

    #[test]
    fn rows_follow_reported_times_and_leave_unreported_offsets_out() {
        let (line, _) = compose(Vec::new(), None, &children());
        assert_eq!(line.rows[0].event, Event::Prompt);
        assert_eq!(line.rows[0].offset, Some(0));
        let offsets = line
            .rows
            .iter()
            .filter_map(|row| row.offset)
            .collect::<Vec<_>>();
        assert!(
            offsets.windows(2).all(|pair| pair[0] <= pair[1]),
            "{offsets:?}"
        );
        let shell = line
            .rows
            .iter()
            .find(|row| row.event == Event::Tool)
            .unwrap();
        assert_eq!(shell.offset, Some(30_000));
        assert_eq!(shell.title, "Run tests");
        assert_eq!(line.rows.last().unwrap().event, Event::Reply);
        let (untimed, _) = compose(
            Vec::new(),
            None,
            &[
                child("done", "completed", 0, 0),
                child("live", "running", 0, 0),
            ],
        );
        assert!(
            untimed
                .rows
                .iter()
                .filter(|row| row.event == Event::Fork)
                .all(|row| row.offset.is_none())
        );
    }

    #[test]
    fn a_pending_gate_sits_on_the_lane_of_the_session_that_raised_it() {
        let gate = |owner: &str| Gate {
            key: format!("gate:{owner}"),
            kind: "Permission",
            title: "Run bun run build".into(),
            owner: owner.into(),
        };
        let (line, _) = compose(vec![gate("live"), gate("ses")], None, &children());
        let gates = line
            .rows
            .iter()
            .filter(|row| row.event == Event::Gate)
            .collect::<Vec<_>>();
        assert_eq!(gates.len(), 2);
        let live = line
            .lanes
            .iter()
            .position(|lane| lane.title.contains("live"))
            .unwrap();
        assert!(gates.iter().any(|row| row.lane == live + 1));
        assert!(gates.iter().any(|row| row.lane == 0));
    }

    #[test]
    fn history_links_both_prompts_and_keeps_lane_owners_and_offsets() {
        let (_, units) = compose(Vec::new(), None, &children());
        let board = atelier::board(&Input {
            session: Some("ses"),
            units: &units,
            children: &children(),
            origins: None,
            gates: Vec::new(),
            older_history: false,
            picked: Some(0),
            live: None,
        });
        let line = history(&board.groups);
        assert_eq!(
            line.rows
                .iter()
                .filter(|row| row.event == Event::Prompt)
                .map(|row| row.unit.as_str())
                .collect::<Vec<_>>(),
            ["u1", "u2"]
        );
        for lane in &line.lanes {
            assert_eq!(line.rows[lane.fork].event, Event::Fork);
            assert_eq!(line.rows[lane.fork].unit, "u2");
        }
    }

    #[test]
    fn an_older_unit_shows_no_running_tip_and_offsets_label_like_a_clock() {
        let (line, _) = compose(Vec::new(), Some(0), &[]);
        assert!(!line.running);
        assert!(line.lanes.is_empty());
        assert_eq!(offset_label(12_000), "+0:12");
        assert_eq!(offset_label(100_000), "+1:40");
        assert_eq!(offset_label(3_725_000), "+1:02:05");
    }
}
