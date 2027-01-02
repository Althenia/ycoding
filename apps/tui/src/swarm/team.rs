use super::{Node, Outcome, Page, open, state_glyph, summary};
use crate::{
    chrome::LABEL,
    operations::Kind,
    projects::{BORDER, Canvas, ERROR, INFO, QUIET, SELECTED, SUCCESS, TEXT, WARNING, truncate},
    session::App,
    shell::{self, Coverage, Shell},
    terminal::{Key, cell_width, safe, wrap_words},
    wire::field,
};
use serde_json::Value;
use std::{cell::RefCell, collections::BTreeMap, ops::Range};

const WIDE_CARD: usize = 60;

#[derive(Clone, PartialEq, Eq)]
struct Target {
    session: String,
    parent: Option<String>,
    shell: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    Project,
    Machine,
}

#[derive(Clone)]
enum Control {
    Select(Target),
    Stop(Target),
    Filter(Filter),
    Option(usize),
    Fold(Target),
    Destination(&'static str),
    Action(Key),
}

struct Spot {
    rows: Range<usize>,
    cols: Range<usize>,
    control: Control,
}

struct Menu {
    kind: Filter,
    selected: usize,
    choices: Vec<(Option<String>, String)>,
}

#[derive(Default)]
pub(super) struct State {
    target: Option<Target>,
    presented: RefCell<Option<Target>>,
    project: Option<String>,
    connected_only: bool,
    menu: Option<Menu>,
    spots: RefCell<Vec<Spot>>,
}

struct Owner<'a> {
    project: &'a str,
    raw: &'a Value,
    info: &'a Value,
    task: Option<&'a Value>,
    commands: Vec<&'a Shell>,
    matched: bool,
    included: bool,
}

struct Item<'a> {
    node: usize,
    shell: Option<&'a Shell>,
    parent: Option<usize>,
    last_child: Option<usize>,
    target: Target,
    context: bool,
}

struct Tree<'a> {
    owners: Vec<Owner<'a>>,
    items: Vec<Item<'a>>,
    projects: BTreeMap<&'a str, String>,
    selected: Option<usize>,
    agents: usize,
    shells: usize,
}

fn machine(app: &App) -> &'static str {
    if app.remote_runtime {
        "Connected machine"
    } else {
        "This machine"
    }
}

fn managed(node: &Node<'_>) -> bool {
    matches!(node.row.role, "subagent" | "supervisor") && node.parent.is_some()
}

fn active(node: &Node<'_>) -> bool {
    managed(node) && crate::operations::active(node.row.state)
}

fn shell_project<'a>(shell: &'a Shell, fallback: &'a str) -> &'a str {
    field(&shell.info, "projectID").unwrap_or(fallback)
}

impl<'a> Tree<'a> {
    fn new(app: &'a App, page: &Page, nodes: &[Node<'a>]) -> Self {
        let swarm = app.rail_swarm.as_ref().expect("loaded Team board");
        let raw: BTreeMap<_, _> = swarm.data["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|value| Some((field(value, "sessionID")?, value)))
            .collect();
        let mut sessions: BTreeMap<_, _> = app
            .list
            .iter()
            .filter_map(|info| Some((field(info, "id")?, info)))
            .filter(|(id, _)| raw.contains_key(id))
            .collect();
        if let Some(id) =
            field(app.session_info(), "id").filter(|id| app.id.as_deref() == Some(*id))
        {
            sessions.insert(id, app.session_info());
        }
        let tasks: BTreeMap<_, _> = app
            .composer
            .page
            .iter()
            .flat_map(|page| &page.tasks)
            .filter_map(|task| Some(((field(task, "parentID")?, field(task, "sessionID")?), task)))
            .collect();
        let mut by_owner = BTreeMap::<&str, Vec<&Shell>>::new();
        for command in app
            .shells
            .iter()
            .filter(|shell| !shell.id.is_empty() && shell.status() == "running")
        {
            by_owner.entry(&command.owner).or_default().push(command);
        }
        let group = app
            .inline_projects
            .as_ref()
            .and_then(|projects| projects.items.as_ref())
            .and_then(|groups| groups.iter().find(|group| group.id == swarm.group));
        let choose = |id: &str| {
            page.team
                .project
                .as_deref()
                .is_none_or(|filter| filter == id)
        };
        let mut projects = BTreeMap::new();
        let mut owners: Vec<Owner<'a>> = Vec::with_capacity(nodes.len());
        let mut agents = 0;
        let mut shells = 0;
        for node in nodes {
            let id = node.row.id;
            let info = sessions.get(id).copied().unwrap_or(&Value::Null);
            let parent = node.parent.map(|index| nodes[index].row.id);
            let task = parent.and_then(|owner| tasks.get(&(owner, id)).copied());
            let project = field(info, "projectID")
                .or_else(|| field(&info["location"], "directory"))
                .or_else(|| {
                    node.parent
                        .filter(|_| managed(node) || node.row.bucket == "blocked")
                        .map(|i| owners[i].project)
                })
                .unwrap_or(&swarm.group);
            projects.entry(project).or_insert_with(|| {
                let label = crate::operations::project_name(info)
                    .or_else(|| {
                        field(&info["location"], "directory").and_then(|dir| {
                            dir.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next()
                        })
                    })
                    .or_else(|| group.filter(|g| g.id == project).map(|g| g.name.as_str()))
                    .unwrap_or(if project == swarm.group {
                        "This project"
                    } else {
                        project
                    });
                safe(label)
            });
            let matched = choose(project);
            agents += usize::from(matched && active(node));
            let mut commands = by_owner.remove(id).unwrap_or_default();
            commands.retain(|&command| {
                let key = shell_project(command, project);
                projects.entry(key).or_insert_with(|| safe(key));
                choose(key)
            });
            shells += commands.len();
            owners.push(Owner {
                project,
                raw: raw.get(id).copied().unwrap_or(&Value::Null),
                info,
                task,
                included: matched || !commands.is_empty(),
                commands,
                matched,
            });
        }
        for (index, node) in nodes.iter().enumerate().rev() {
            if owners[index].included
                && let Some(parent) = node.parent
            {
                owners[parent].included = true;
            }
        }
        let mut stack = nodes
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, node)| node.parent.is_none())
            .map(|(i, _)| (i, None::<usize>, None::<&Shell>))
            .collect::<Vec<_>>();
        let mut items: Vec<Item<'a>> = Vec::with_capacity(nodes.len() + shells);
        while let Some((index, parent, shell)) = stack.pop() {
            let node = &nodes[index];
            let owner = &owners[index];
            if !owner.included {
                continue;
            }
            let position = items.len();
            if let Some(parent) = parent {
                items[parent].last_child = Some(position);
            }
            items.push(Item {
                node: index,
                shell,
                parent,
                last_child: None,
                context: shell.is_none() && !owner.matched,
                target: Target {
                    session: node.row.id.to_owned(),
                    parent: node.parent.map(|i| nodes[i].row.id.to_owned()),
                    shell: shell.map(|s| s.id.clone()),
                },
            });
            if shell.is_some() || (owner.matched && page.collapsed_rows.contains(node.row.id)) {
                continue;
            }
            stack.extend(
                owner
                    .commands
                    .iter()
                    .rev()
                    .map(|&s| (index, Some(position), Some(s))),
            );
            stack.extend(
                node.children
                    .iter()
                    .rev()
                    .map(|&i| (i, Some(position), None)),
            );
        }
        let selected = page
            .team
            .target
            .as_ref()
            .and_then(|target| {
                items
                    .iter()
                    .position(|row| !row.context && row.target == *target)
            })
            .or_else(|| {
                [page.selected.as_deref(), app.id.as_deref()]
                    .into_iter()
                    .flatten()
                    .find_map(|id| {
                        items.iter().position(|item| {
                            !item.context && item.shell.is_none() && item.target.session == id
                        })
                    })
            })
            .or_else(|| items.iter().position(|row| !row.context));
        Self {
            owners,
            items,
            projects,
            selected,
            agents,
            shells,
        }
    }

    fn menu(&self, app: &App, page: &Page, kind: Filter) -> Menu {
        let selected = match kind {
            Filter::Machine => usize::from(page.team.connected_only),
            Filter::Project => page
                .team
                .project
                .as_deref()
                .and_then(|id| self.projects.keys().position(|p| *p == id))
                .map_or(0, |n| n + 1),
        };
        let choices = match kind {
            Filter::Machine => vec![(None, "All machines".into()), (None, machine(app).into())],
            Filter::Project => std::iter::once((None, "All projects".into()))
                .chain(
                    self.projects
                        .iter()
                        .map(|(&id, name)| (Some(id.to_owned()), name.clone())),
                )
                .collect(),
        };
        Menu {
            kind,
            selected,
            choices,
        }
    }
}

impl Item<'_> {
    fn select(&self, page: &mut Page) {
        page.selected = Some(self.target.session.clone());
        page.team.target = Some(self.target.clone());
    }

    fn can_stop(&self, app: &App, node: &Node<'_>) -> bool {
        !self.context
            && app.can_write()
            && app
                .rail_swarm
                .as_ref()
                .is_some_and(|board| !board.dirty && board.read.is_none())
            && match self.shell {
                Some(command) => {
                    command.owner == node.row.id
                        && app.shell_list_error.is_none()
                        && app.shell_coverage != Coverage::Unread
                }
                None => active(node) && node.row.state != "cancelling",
            }
    }

    fn stop(&self, app: &App, node: &Node<'_>) -> Outcome {
        if !self.can_stop(app, node) {
            return Outcome::None;
        }
        if let Some(command) = self.shell {
            Outcome::Stop(Kind::Shell, command.id.clone(), command.owner.clone())
        } else if let Some(parent) = &self.target.parent {
            Outcome::Stop(Kind::Agent, self.target.session.clone(), parent.clone())
        } else {
            Outcome::None
        }
    }

    fn activate(&self, app: &App, node: &Node<'_>) -> Outcome {
        if let Some(command) = self.shell {
            Outcome::Output(command.id.clone())
        } else {
            open(app, node)
        }
    }
}

fn toggle(page: &mut Page, item: &Item<'_>) {
    if item.shell.is_none()
        && !page.collapsed_rows.remove(&item.target.session)
        && item.last_child.is_some()
    {
        page.collapsed_rows.insert(item.target.session.clone());
    }
    item.select(page);
}

impl Page {
    pub(crate) fn menu_open(&self) -> bool {
        self.machines.is_open() || self.team.menu.is_some()
    }
}

fn menu_key(page: &mut Page, key: &Key, click: Option<Control>) {
    let Some(mut menu) = page.team.menu.take() else {
        return;
    };
    let last = menu.choices.len() - 1;
    let at = menu.selected;
    menu.selected = match (key, &click) {
        (Key::Enter, _) | (_, Some(Control::Option(_))) => {
            let index = if let Some(Control::Option(choice)) = click {
                choice
            } else {
                at
            };
            let Some((value, _)) = menu.choices.get(index) else {
                return;
            };
            match menu.kind {
                Filter::Machine => page.team.connected_only = index == 1,
                Filter::Project => page.team.project = value.clone(),
            }
            return;
        }
        (Key::Escape | Key::Click { .. } | Key::Char('f' | 'm'), _) => return,
        (Key::Up | Key::Char('k') | Key::Wheel { up: true, .. }, _) => at.saturating_sub(1),
        (Key::Down | Key::Char('j') | Key::Wheel { up: false, .. }, _) => (at + 1).min(last),
        (Key::Home, _) => 0,
        (Key::End, _) => last,
        _ => at,
    };
    page.team.menu = Some(menu);
}

pub(super) fn key(app: &App, page: &mut Page, nodes: &[Node<'_>], key: &Key) -> Outcome {
    let click = match key {
        Key::Click { row, col } => page
            .team
            .spots
            .borrow()
            .iter()
            .rev()
            .find(|spot| spot.rows.contains(row) && spot.cols.contains(col))
            .map(|spot| spot.control.clone()),
        _ => None,
    };
    if page.team.menu.is_some() {
        let previous = page.team.project.clone();
        menu_key(page, key, click);
        if page.team.project != previous {
            let updated = Tree::new(app, page, nodes);
            if let Some(index) = updated.selected {
                updated.items[index].select(page);
            }
        }
        return Outcome::None;
    }
    if let Some(Control::Destination(id)) = click {
        return Outcome::Destination(id);
    }
    let tree = Tree::new(app, page, nodes);
    let key = if let Some(Control::Action(action)) = &click {
        action
    } else {
        key
    };
    let filter = match (key, &click) {
        (_, Some(Control::Filter(kind))) => Some(*kind),
        (Key::Char('m'), _) => Some(Filter::Machine),
        (Key::Char('f'), _) => Some(Filter::Project),
        _ => None,
    };
    if let Some(filter) = filter {
        page.team.menu = Some(tree.menu(app, page, filter));
        return Outcome::None;
    }
    match key {
        Key::Escape => return Outcome::Close,
        Key::Char('p') => return Outcome::Processes,
        Key::Char('o' | 'b') => {
            page.team.target = None;
            *page.team.presented.get_mut() = None;
            page.team.spots.get_mut().clear();
            page.office = *key == Key::Char('o');
            page.lanes = !page.office;
            return Outcome::None;
        }
        _ => {}
    }
    let Some(at) = tree.selected else {
        return Outcome::None;
    };
    let current = &tree.items[at];
    let stale = page
        .team
        .target
        .as_ref()
        .or(page.team.presented.borrow().as_ref())
        .is_some_and(|target| target != &current.target);
    let next = match key {
        Key::Enter | Key::Char('x' | ' ') if stale => return Outcome::None,
        Key::Enter => return current.activate(app, &nodes[current.node]),
        Key::Char('x') => return current.stop(app, &nodes[current.node]),
        Key::Char(' ') => {
            toggle(page, current);
            return Outcome::None;
        }
        Key::Up | Key::Char('k') | Key::Wheel { up: true, .. } => {
            (0..at).rev().find(|&i| !tree.items[i].context)
        }
        Key::Down | Key::Char('j') | Key::Wheel { up: false, .. } => {
            ((at + 1)..tree.items.len()).find(|&i| !tree.items[i].context)
        }
        Key::Home => tree.items.iter().position(|row| !row.context),
        Key::End => tree.items.iter().rposition(|row| !row.context),
        Key::Left => current.parent.filter(|&i| !tree.items[i].context),
        Key::Right => tree
            .items
            .get(at + 1)
            .filter(|row| row.parent == Some(at) && !row.context)
            .map(|_| at + 1),
        Key::Tab => {
            if let Some(index) = (current.node + 1..nodes.len())
                .chain(0..=current.node)
                .find(|&i| needs_attention(&tree.owners[i], &nodes[i]))
            {
                let mut ancestor = nodes[index].parent;
                while let Some(i) = ancestor {
                    page.collapsed_rows.remove(nodes[i].row.id);
                    ancestor = nodes[i].parent;
                }
                page.selected = Some(nodes[index].row.id.to_owned());
                page.team.target = Some(Target {
                    session: nodes[index].row.id.to_owned(),
                    parent: nodes[index].parent.map(|i| nodes[i].row.id.to_owned()),
                    shell: None,
                });
            }
            return Outcome::None;
        }
        Key::Click { .. } => {
            let Some(control) = &click else {
                return Outcome::None;
            };
            let (Control::Select(target) | Control::Stop(target) | Control::Fold(target)) = control
            else {
                return Outcome::None;
            };
            let Some(row) = tree
                .items
                .iter()
                .find(|row| !row.context && row.target == *target)
            else {
                return Outcome::None;
            };
            let selected = row.target == current.target;
            row.select(page);
            return match control {
                Control::Stop(_) => row.stop(app, &nodes[row.node]),
                Control::Fold(_) => {
                    toggle(page, row);
                    Outcome::None
                }
                Control::Select(_) if selected => row.activate(app, &nodes[row.node]),
                _ => Outcome::None,
            };
        }
        _ => None,
    };
    if let Some(index) = next {
        tree.items[index].select(page);
    }
    Outcome::None
}

fn needs_attention(owner: &Owner<'_>, node: &Node<'_>) -> bool {
    owner.matched && matches!(node.row.bucket, "waiting" | "failed" | "blocked")
}

fn model(owner: &Owner<'_>) -> String {
    [&owner.raw["model"], &owner.info["model"]]
        .into_iter()
        .chain(owner.task.map(|task| &task["model"]))
        .find_map(|model| {
            let (provider, id) = (field(model, "providerID")?, field(model, "id")?);
            let mut name = crate::chrome::model_id_label(provider, id);
            if let Some(variant) = field(model, "variant") {
                name.push_str(" · ");
                name.push_str(variant);
            }
            Some(safe(&name))
        })
        .unwrap_or_else(|| "model unknown".into())
}

fn age(owner: &Owner<'_>, node: &Node<'_>, now: u64) -> Option<String> {
    let task = owner.task?;
    let start = task["runStartedAt"].as_u64().or_else(|| {
        task["time"]["created"]
            .as_u64()
            .filter(|_| task["run"].as_u64().is_none_or(|run| run == 1))
    })?;
    let end = if active(node) && node.row.state != "paused" {
        now
    } else {
        task["time"]["updated"].as_u64()?
    };
    Some(crate::composer::duration(end.checked_sub(start)?))
}

fn totals(app: &App, tree: &Tree<'_>) -> String {
    let agents = if tree.agents == 1 {
        "1 active subagent".into()
    } else {
        format!("{} active subagents", tree.agents)
    };
    let shells = match app.shell_coverage {
        Coverage::Unread if tree.shells == 0 => "shells not reported".to_owned(),
        Coverage::Unread | Coverage::Partial => format!("{}+ shells", tree.shells),
        _ if tree.shells == 1 => "1 shell".to_owned(),
        _ => format!("{} shells", tree.shells),
    };
    format!("Team lead · {agents} · {shells}")
}

struct Entry {
    start: usize,
    glyph: usize,
    lines: Vec<(String, crate::style::Color)>,
    inline_role: Option<String>,
    status: String,
    stop: Option<&'static str>,
}

fn entries(
    app: &App,
    page: &Page,
    nodes: &[Node<'_>],
    tree: &Tree<'_>,
    width: usize,
    now: u64,
) -> Vec<Entry> {
    let right = width.saturating_sub(2);
    let mut at = 0;
    tree.items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let node = &nodes[item.node];
            let owner = &tree.owners[item.node];
            let depth = node.row.depth + usize::from(item.shell.is_some());
            let glyph = 2 + 3 * depth.min((width.saturating_sub(23) / 3).max(1));
            let room = right.saturating_sub(glyph + 2);
            let stop =
                item.can_stop(app, node)
                    .then_some(if room >= 26 { "x Stop" } else { "Stop" });
            let status = if let Some(command) = item.shell {
                shell::elapsed(&command.info, now)
            } else {
                age(owner, node, now).unwrap_or_default()
            };
            let word = if item.shell.is_some() {
                "running"
            } else {
                node.row.state
            };
            let word = safe(word);
            let tail = room.saturating_sub(stop.map_or(0, |text| cell_width(text) + 2) + 8);
            let status =
                if !status.is_empty() && cell_width(&word) + cell_width(&status) + 2 <= tail {
                    format!("{status}  {word}")
                } else if cell_width(&word) <= tail {
                    word.clone()
                } else {
                    String::new()
                };
            let available = room.saturating_sub(
                stop.map_or(0, |s| cell_width(s) + 2)
                    + if status.is_empty() {
                        0
                    } else {
                        cell_width(&status) + 2
                    },
            );
            let mut lines = Vec::new();
            let mut inline_role = None;
            let ink = if item.context { QUIET } else { TEXT };
            let project = item
                .shell
                .map_or(owner.project, |s| shell_project(s, owner.project));
            let project = tree
                .projects
                .get(project)
                .map_or("Unknown project", String::as_str);
            let machine = machine(app);
            if let Some(command) = item.shell {
                let command = safe(command.command());
                let command = if command.is_empty() {
                    "Command unavailable"
                } else {
                    &command
                };
                let mut wrapped = wrap_words(command, available.max(1)).into_iter();
                lines.push((wrapped.next().unwrap_or_default(), ink));
                lines.extend(wrapped.map(|line| (line, TEXT)));
                let label = format!("{project} / {machine} / {}", safe(node.row.title));
                lines.push((truncate(&label, room), LABEL));
            } else {
                let mut title = safe(node.row.title);
                if page.collapsed_rows.contains(node.row.id) && !item.context {
                    title.insert_str(0, "▸ ");
                }
                if let Some(agent) =
                    field(owner.raw, "agentID").filter(|agent| *agent != node.row.title)
                {
                    let agent = safe(agent);
                    if cell_width(&agent) + cell_width(&title) + 2 <= available {
                        title = format!("{agent}  {title}");
                    }
                }
                lines.push((truncate(&title, available), ink));
                if node.row.role == "master" {
                    lines.extend(
                        wrap_words(&totals(app, tree), room)
                            .into_iter()
                            .map(|line| (line, QUIET)),
                    );
                }
                let mut role = safe(node.row.role);
                if app.id.as_deref() == Some(node.row.id) {
                    role.push_str(" · current Session");
                }
                if item.context {
                    role.push_str(" · parent");
                }
                let compact = width < WIDE_CARD
                    && tree.selected != Some(index)
                    && !item.context
                    && node.row.role != "master";
                if compact
                    && !role.is_empty()
                    && cell_width(&title) + cell_width(&role) + 3 <= available
                {
                    inline_role = Some(format!(" · {role}"));
                } else if compact || node.row.bucket == "blocked" {
                    lines.push((truncate(&role, room), QUIET));
                } else {
                    let place = format!("{project} / {machine}");
                    let mut profile = model(owner);
                    if let Some(branch) = app.branch.as_deref().filter(|branch| {
                        !branch.is_empty() && app.id.as_deref() == Some(node.row.id)
                    }) {
                        profile.push_str(" · ");
                        profile.push_str(&safe(branch));
                    }
                    let meta = format!("{role} · {place}");
                    if profile == "model unknown"
                        && cell_width(&meta) + cell_width(&profile) + 3 <= room
                    {
                        lines.push((format!("{meta} · {profile}"), QUIET));
                    } else {
                        if cell_width(&meta) <= room {
                            lines.push((meta, QUIET));
                        } else {
                            lines.push((truncate(&role, room), QUIET));
                            lines.push((truncate(&format!("{machine} / {project}"), room), QUIET));
                        }
                        lines.push((truncate(&profile, room), LABEL));
                    }
                }
                if node.row.role == "master" && nodes.len() == 1 && tree.shells == 0 {
                    lines.push((
                        truncate("No subagents, supervisors or members yet", room),
                        QUIET,
                    ));
                }
                if let Some(detail) = node.row.detail {
                    lines.extend(
                        wrap_words(detail, room)
                            .into_iter()
                            .take(4)
                            .map(|part| (part, super::alert(&node.row))),
                    );
                }
            }
            if status.is_empty() && !word.is_empty() {
                lines.insert(1, (truncate(&word, room), QUIET));
            }
            let start = at;
            at += lines.len() + usize::from(width >= WIDE_CARD);
            Entry {
                start,
                glyph,
                lines,
                inline_role,
                status,
                stop,
            }
        })
        .collect()
}

fn selector(
    canvas: &mut Canvas,
    spots: &mut Vec<Spot>,
    x: usize,
    end: usize,
    label: &str,
    kind: Filter,
) {
    let text = truncate(label, end.saturating_sub(x + 2));
    let at = canvas.text(x, 1, end, &text, TEXT, false);
    let edge = canvas.text(at, 1, end, " ▾", LABEL, false);
    spots.push(Spot {
        rows: 1..2,
        cols: x..edge,
        control: Control::Filter(kind),
    });
}

fn menu(canvas: &mut Canvas, spots: &mut Vec<Spot>, menu: &Menu, size: (usize, usize)) {
    let (width, height) = size;
    let labels = &menu.choices;
    let room = width.saturating_sub(4).min(48);
    let x = (width - room) / 2;
    let right = x + room;
    let visible = labels.len().min(height.saturating_sub(5));
    let at = menu.selected;
    let start = (at + 1).saturating_sub(visible);
    let top = (height - visible - 4) / 2;
    spots.clear();
    canvas.opaque((x, top, room, visible + 4), crate::dialog::PANEL);
    let (title, note) = match menu.kind {
        Filter::Project => ("Project", "Projects on this Team board"),
        Filter::Machine => ("Machine", "Only the connected runtime is known."),
    };
    canvas.text(x + 2, top, right - 1, title, TEXT, true);
    for (offset, (_, name)) in labels.iter().skip(start).take(visible).enumerate() {
        let choice = start + offset;
        let y = top + 1 + offset;
        if at == choice {
            canvas.band(x, y, room, SELECTED);
            canvas.text(x, y, right, "▌", crate::chrome::ACTIVE, true);
        }
        canvas.text(
            x + 2,
            y,
            right - 1,
            &truncate(name, room - 3),
            if at == choice { INFO } else { TEXT },
            at == choice,
        );
        spots.push(Spot {
            rows: y..y + 1,
            cols: x..right,
            control: Control::Option(choice),
        });
    }
    canvas.text(
        x + 2,
        top + visible + 1,
        right - 1,
        &truncate(note, room - 3),
        QUIET,
        false,
    );
    canvas.text(
        x + 2,
        top + visible + 2,
        right - 1,
        if room >= 38 {
            "↑↓ choose · enter apply · esc close"
        } else {
            "enter · esc"
        },
        QUIET,
        false,
    );
}

fn footer(
    canvas: &mut Canvas,
    spots: &mut Vec<Spot>,
    selected: Option<&Item<'_>>,
    nodes: &[Node<'_>],
    app: &App,
    cols: Range<usize>,
    y: usize,
) {
    let action = match selected {
        Some(item) if item.shell.is_some() => "Open output",
        Some(item)
            if nodes[item.node].row.bucket != "blocked"
                && app.id.as_deref() != Some(item.target.session.as_str()) =>
        {
            "Open Session"
        }
        _ => "",
    };
    let show = !action.is_empty() && cols.len() >= cell_width(action) + 25;
    let right = if show {
        cols.end - cell_width(action) - 2
    } else {
        cols.end
    };
    if show {
        canvas.text(right + 2, y, cols.end, action, INFO, true);
        spots.push(Spot {
            rows: y..y + 1,
            cols: right + 2..cols.end,
            control: Control::Action(Key::Enter),
        });
    }
    let mut hints = vec![
        ("↑↓ move", Key::Down),
        ("o office", Key::Char('o')),
        ("b board", Key::Char('b')),
        ("space collapse", Key::Char(' ')),
        ("p processes", Key::Char('p')),
    ];
    if selected.is_some_and(|item| nodes[item.node].row.bucket != "blocked") {
        hints.push(("enter open", Key::Enter));
    }
    hints.push(("esc back", Key::Escape));
    while hints.len() > 1
        && hints
            .iter()
            .map(|(text, _)| cell_width(text))
            .sum::<usize>()
            + (hints.len() - 1) * 3
            > right - cols.start
    {
        hints.remove(usize::from(hints.len() > 3));
    }
    let mut at = cols.start;
    for (text, key) in hints {
        if at != cols.start {
            at = canvas.text(at, y, right, " · ", QUIET, false);
        }
        let end = canvas.text(at, y, right, text, QUIET, false);
        spots.push(Spot {
            rows: y..y + 1,
            cols: at..end,
            control: Control::Action(key),
        });
        at = end;
    }
}

pub(super) fn draw(
    canvas: &mut Canvas,
    app: &App,
    page: &Page,
    nodes: &[Node<'_>],
    size: (usize, usize),
    now: u64,
) {
    let tree = Tree::new(app, page, nodes);
    let mut spots = page.team.spots.borrow_mut();
    spots.clear();
    let (width, height) = size;
    let card = (width - 4).min(112);
    let left = (width - card) / 2;
    let right = left + card;
    let end = right.min(width.saturating_sub(12));
    let after = canvas.text(left, 0, end, "Team", TEXT, true);
    canvas.text(
        after,
        0,
        end,
        &summary(nodes, end.saturating_sub(after)),
        QUIET,
        false,
    );
    let label = match &page.team.project {
        None => "All projects",
        Some(id) => tree
            .projects
            .get(id.as_str())
            .map_or("Unavailable project", String::as_str),
    };
    let project = format!("f {label}");
    let machine = if page.team.connected_only {
        format!("m {}", machine(app))
    } else {
        "m All machines".to_owned()
    };
    let split = left + (cell_width(&project) + 4).min(card.saturating_sub(18).max(card / 2));
    selector(
        canvas,
        &mut spots,
        left,
        split - 1,
        &project,
        Filter::Project,
    );
    selector(canvas, &mut spots, split, right, &machine, Filter::Machine);
    let top = if height >= 14 { 3 } else { 2 };
    let bottom = height - 1;
    let visible = bottom - top;
    let current = tree.selected.and_then(|i| tree.items.get(i));
    *page.team.presented.borrow_mut() = current.map(|row| row.target.clone());
    footer(canvas, &mut spots, current, nodes, app, left..right, bottom);
    if top == 3
        && tree
            .owners
            .iter()
            .zip(nodes)
            .any(|(owner, node)| needs_attention(owner, node))
    {
        let end = canvas.text(left, 2, right, "Tab · Needs attention", WARNING, false);
        spots.push(Spot {
            rows: 2..3,
            cols: left..end,
            control: Control::Action(Key::Tab),
        });
    }
    let links = [
        ("Projects", "projects"),
        ("Shells", "shells"),
        ("← Focus", "focus"),
    ];
    let occupied = spots
        .iter()
        .filter(|spot| spot.rows.contains(&2))
        .map(|spot| spot.cols.end + 2)
        .max()
        .unwrap_or(left);
    let link_width = links
        .iter()
        .map(|(label, _)| cell_width(label))
        .sum::<usize>()
        + 2 * (links.len() - 1);
    if top == 3 && occupied + link_width <= right {
        let mut x = right - link_width;
        for (label, id) in links {
            let end = canvas.text(x, 2, right, label, INFO, true);
            spots.push(Spot {
                rows: 2..3,
                cols: x..end,
                control: Control::Destination(id),
            });
            x = end + 2;
        }
    }
    let entries = entries(app, page, nodes, &tree, card, now);
    let scroll = tree.selected.map_or(0, |i| {
        let row = &entries[i];
        (row.start + row.lines.len())
            .saturating_sub(visible)
            .min(row.start)
    });
    let used = entries
        .last()
        .map_or(2, |row| row.start + row.lines.len() + 1)
        .saturating_sub(scroll)
        .min(visible);
    canvas.sheet((left, top, card, used), ("", TEXT));
    if tree.items.is_empty() {
        canvas.text(left + 2, top, right - 1, "No Sessions match", QUIET, false);
    }
    let tick = app.settings.animations().then_some(crate::ink::step(now));
    let mut prior = vec![None::<usize>; tree.items.len()];
    for (index, item) in tree.items.iter().enumerate() {
        let row = &entries[index];
        let start = row.start;
        let stop = start + row.lines.len();
        let glyph = left + row.glyph;
        if let Some(parent) = item.parent {
            let rail = left + entries[parent].glyph;
            let from = prior[parent]
                .replace(start)
                .unwrap_or(entries[parent].start)
                + 1;
            if rail < glyph {
                for offset in from.max(scroll)..start.min(scroll + visible) {
                    canvas.text(rail, top + offset - scroll, glyph, "│", BORDER, false);
                }
                if (scroll..scroll + visible).contains(&start) {
                    let twig = if tree.items[parent].last_child == Some(index) {
                        "└─"
                    } else {
                        "├─"
                    };
                    canvas.text(rail, top + start - scroll, glyph, twig, BORDER, false);
                }
            }
        }
        if stop <= scroll || start >= scroll + visible {
            continue;
        }
        let selected = tree.selected == Some(index);
        let range = top + start.max(scroll) - scroll..top + stop.min(scroll + visible) - scroll;
        if selected {
            for y in range.clone() {
                canvas.band(left, y, card, SELECTED);
                canvas.text(left, y, right, "▌", crate::chrome::ACTIVE, false);
            }
        }
        if !item.context {
            spots.push(Spot {
                rows: range,
                cols: left..right,
                control: Control::Select(item.target.clone()),
            });
        }
        let node = &nodes[item.node];
        let (mark, ink) = if item.shell.is_some() {
            ("$", SUCCESS)
        } else {
            state_glyph(&node.row, tick)
        };
        let ink = if item.context { QUIET } else { ink };
        for (offset, (text, tone)) in row.lines.iter().enumerate() {
            let line = start + offset;
            if !(scroll..scroll + visible).contains(&line) {
                continue;
            }
            let y = top + line - scroll;
            let mut limit = right - 2;
            if offset == 0 {
                if card >= WIDE_CARD && node.row.role == "master" && item.shell.is_none() {
                    canvas.text(left + 1, y, glyph, "Y", SUCCESS, true);
                }
                canvas.text(glyph, y, limit, mark, ink, true);
                if item.shell.is_none()
                    && !item.context
                    && (item.last_child.is_some()
                        || page.collapsed_rows.contains(&item.target.session))
                {
                    spots.push(Spot {
                        rows: y..y + 1,
                        cols: glyph..glyph + 2,
                        control: Control::Fold(item.target.clone()),
                    });
                }
                if let Some(stop) = row.stop {
                    let x = limit - cell_width(stop);
                    canvas.text(x, y, limit, stop, ERROR, true);
                    spots.push(Spot {
                        rows: y..y + 1,
                        cols: x..limit,
                        control: Control::Stop(item.target.clone()),
                    });
                    limit = x - 2;
                }
                if !row.status.is_empty() {
                    let x = limit - cell_width(&row.status);
                    canvas.text(x, y, limit, &row.status, ink, false);
                    limit = x - 2;
                }
            }
            let end = canvas.text(
                glyph + 2,
                y,
                limit,
                text,
                *tone,
                offset == 0 && (selected || node.row.role == "master"),
            );
            if offset == 0
                && let Some(role) = &row.inline_role
            {
                canvas.text(end, y, limit, role, QUIET, false);
            }
        }
    }
    if let Some(picker) = &page.team.menu {
        menu(canvas, &mut spots, picker, size);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{dialog::PANEL, testing};

    #[test]
    fn filter_overlay_replaces_complete_cells() {
        let size = (64, 24);
        let mut canvas = Canvas::new(size);
        canvas.text(6, 14, 64, &format!("L界{}界R", "x".repeat(46)), ERROR, true);
        let picker = Menu {
            kind: Filter::Project,
            selected: 1,
            choices: vec![
                (None, "All projects".into()),
                (Some("project".into()), "旅行".into()),
            ],
        };
        let mut spots = vec![Spot {
            rows: 0..24,
            cols: 0..64,
            control: Control::Action(Key::Enter),
        }];
        menu(&mut canvas, &mut spots, &picker, size);
        let grid = testing::grid(&canvas.frame(None));
        assert!(grid.rows()[11].contains("旅行"));
        assert_eq!(spots.len(), 2);
        assert!(
            spots
                .iter()
                .all(|spot| matches!(spot.control, Control::Option(_)))
        );
        assert_eq!(spots[1].rows, 11..12);
        let row = grid.row(14);
        assert_eq!(row[6].symbol(), "L");
        assert_eq!(row[57].symbol(), "R");
        assert!(
            row[7..57]
                .iter()
                .all(|cell| cell.symbol() == " " && !cell.bold)
        );
        assert!(row[8..56].iter().all(|cell| cell.bg == testing::rgb(PANEL)));
    }
}
