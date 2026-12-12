//! The Atelier Timeline model: a river of the resident prompt units and a git-graph chronology
//! of the selected unit.
//!
//! Everything derives from the composed [`Canvas`]: units, Team children, shells, captured
//! changes and pending decisions the Session reported. A time, duration or label that was not
//! reported is absent, never filled in.

use crate::{
    atelier::{Canvas, Sheet, Status, Unit},
    team,
    ui::TeamChild,
};

pub const MIN_SHARE: f32 = 0.06;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Done,
    Running,
    Waiting,
    Failed,
    Interrupted,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub index: usize,
    pub title: String,
    pub state: State,
    pub steps: usize,
    pub duration: Option<u64>,
    pub share: f32,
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
    pub segments: Vec<Segment>,
    pub unit: Option<String>,
    pub running: bool,
    pub lanes: Vec<Lane>,
    pub rows: Vec<Row>,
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
        "running" | "streaming" | "active" | "busy" | "pending" | "queued" => State::Running,
        "failed" | "error" | "errored" => State::Failed,
        "interrupted" | "cancelled" | "canceled" | "stopped" => State::Interrupted,
        _ => State::Done,
    }
}

fn first_line(text: &str, limit: usize) -> String {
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

/// One segment per resident unit. Widths follow durations only when every unit reported one.
pub fn segments(units: &[Unit], waiting: bool) -> Vec<Segment> {
    let durations = units
        .iter()
        .map(|unit| unit.ended.map(|ended| ended.saturating_sub(unit.started)))
        .map(|duration| duration.filter(|duration| *duration > 0))
        .collect::<Vec<_>>();
    let proportional = !units.is_empty() && durations.iter().all(Option::is_some);
    let total = durations.iter().flatten().sum::<u64>().max(1) as f32;
    let mut shares = units
        .iter()
        .enumerate()
        .map(|(index, _)| {
            if proportional {
                (durations[index].unwrap_or_default() as f32 / total).max(MIN_SHARE)
            } else {
                1.
            }
        })
        .collect::<Vec<_>>();
    let sum = shares.iter().sum::<f32>().max(f32::EPSILON);
    shares.iter_mut().for_each(|share| *share /= sum);
    let last = units.len().saturating_sub(1);
    units
        .iter()
        .enumerate()
        .map(|(index, unit)| Segment {
            index,
            title: title_of(unit),
            state: if waiting && index == last {
                State::Waiting
            } else {
                state_of(unit.status)
            },
            steps: unit.steps,
            duration: durations[index],
            share: shares[index],
        })
        .collect()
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

/// Composes the displayed unit into a chronology: the root agent's thread, each subagent as a
/// parallel lane that forks off and merges back, and the events on those lanes.
pub fn timeline(canvas: &Canvas, units: &[Unit]) -> Timeline {
    let waiting = canvas.latest
        && canvas
            .lanes
            .iter()
            .flat_map(|(_, placed)| placed)
            .any(|placed| matches!(placed.sheet, Sheet::Gate(_)));
    let segments = segments(units, waiting);
    let Some(unit) = canvas.unit.as_ref() else {
        return Timeline {
            segments,
            unit: None,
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
        let sort = offset.unwrap_or(previous);
        previous = sort;
        rows.push(Pending {
            sort,
            row: Row { offset, ..row },
        });
    };
    let base = |key: String, lane: usize, event: Event, kicker: &str, title: String| Row {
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
    for (index, shell) in unit.shells.iter().enumerate() {
        push(
            &mut rows,
            relative(shell.started),
            Row {
                state: Some(child_state(&shell.status)),
                summary: shell.summary.clone(),
                ..base(
                    format!("shell:{}:{index}", unit.id),
                    0,
                    Event::Tool,
                    &format!("Shell {:02}", index + 1),
                    shell.title.clone(),
                )
            },
        );
    }
    let mut merges = forks
        .iter()
        .filter(|(_, child)| child_state(&child.status) != State::Running)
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
                    if state == State::Failed {
                        Event::Cap
                    } else {
                        Event::Merge
                    },
                    if state == State::Failed {
                        "Subagent failed"
                    } else {
                        "Merged"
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
            Sheet::Diff { files, hidden, .. } => {
                for file in files {
                    push(
                        &mut rows,
                        None,
                        Row {
                            summary: Some(format!("+{} −{}", file.additions, file.deletions)),
                            ..base(
                                placed.id.clone(),
                                0,
                                Event::Artifact,
                                "Changed file",
                                file.path.clone(),
                            )
                        },
                    );
                }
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
    if let Some(answer) = &unit.answer {
        push(
            &mut rows,
            relative(unit.ended),
            Row {
                summary: Some(format!(
                    "{} step{} · {} tool{}",
                    unit.steps,
                    if unit.steps == 1 { "" } else { "s" },
                    unit.tools,
                    if unit.tools == 1 { "" } else { "s" }
                )),
                state: Some(state_of(unit.status)),
                ..base(
                    format!("agent:{}", unit.id),
                    0,
                    Event::Reply,
                    &format!(
                        "Reply{}",
                        unit.agent
                            .as_deref()
                            .map(|agent| format!(" · {agent}"))
                            .unwrap_or_default()
                    ),
                    first_line(answer, 72),
                )
            },
        );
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
        segments,
        unit: Some(unit.id.clone()),
        running: unit.status == Status::Running,
        lanes: ordered.into_iter().flatten().collect(),
        rows,
    }
}

pub fn lane_count(timeline: &Timeline) -> usize {
    1 + timeline.lanes.len()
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
        });
        (timeline(&canvas, &units), units)
    }

    fn children() -> Vec<TeamChild> {
        vec![
            child("done", "completed", 110_000, 140_000),
            child("live", "running", 120_000, 150_000),
        ]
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
        assert_eq!(line.segments.last().unwrap().state, State::Waiting);
    }

    #[test]
    fn the_river_is_proportional_only_when_every_unit_reported_a_duration() {
        let (line, units) = compose(Vec::new(), None, &children());
        let shares = line
            .segments
            .iter()
            .map(|segment| segment.share)
            .collect::<Vec<_>>();
        assert!((shares.iter().sum::<f32>() - 1.).abs() < 1e-4);
        assert!(
            shares[1] > shares[0],
            "the longer unit is wider: {shares:?}"
        );
        let mut open = units.clone();
        open[0].ended = None;
        let equal = segments(&open, false);
        assert!((equal[0].share - equal[1].share).abs() < 1e-6);
        assert_eq!(equal[0].duration, None);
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
