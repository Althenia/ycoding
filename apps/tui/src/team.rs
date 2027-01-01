use crate::{
    chrome::{ERROR, INFO, LABEL, SELECTED, SUBDUED, SUCCESS, TEXT, WARNING},
    operations::{self, Kind, Target},
    projects::Canvas,
    session::App,
    shell::Coverage,
    style::Color,
    team_motion::Sprite,
    terminal::{cell_width, safe, safe_multiline, trim_cells},
    wire::field,
};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Filter {
    All,
    Agents,
    Shells,
    Held,
    Finished,
}
impl Filter {
    pub(crate) fn matches(self, item: &Entry) -> bool {
        match self {
            Self::All => item.active,
            Self::Agents => item.running && item.target.kind == Kind::Agent,
            Self::Shells => item.running && item.target.kind == Kind::Shell,
            Self::Held => item.held,
            Self::Finished => !item.active,
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Control {
    Steer(String),
    Pause,
    Resume,
    Stop,
    Retry,
    Output,
    Activity,
    Session,
}

pub(crate) struct Entry {
    pub target: Target,
    pub revision: Option<u64>,
    pub name: String,
    pub label: String,
    pub description: String,
    pub machine: String,
    pub elapsed: String,
    pub state: String,
    pub progress: String,
    pub active: bool,
    pub running: bool,
    pub held: bool,
    pub protected: Option<String>,
}

impl Entry {
    fn sprite(&self) -> Sprite {
        Sprite::new(
            &self.target.id,
            self.target.kind == Kind::Shell,
            self.running,
        )
    }
    pub(crate) fn status(&self, app: &App) -> (String, Color) {
        let (symbol, color) = match self.state.as_str() {
            "Running" => return (format!("{} Running", self.sprite().signal(app)), INFO),
            "Starting" => ("◌", INFO),
            "Supervising" => ("◇", INFO),
            "Waiting" => ("◷", WARNING),
            "Paused" => ("Ⅱ", WARNING),
            "Completed" => ("✓", SUCCESS),
            "Failed" => ("!", ERROR),
            "Lost" => ("?", ERROR),
            "Cancelling" => ("◫", LABEL),
            "Cancelled" => ("×", LABEL),
            "Stopped" => ("■", ERROR),
            _ => ("?", SUBDUED),
        };
        (format!("{symbol} {}", self.state), color)
    }
    pub(crate) fn portrait(
        &self,
        app: &App,
        paper: &mut Canvas,
        area: (usize, usize, usize, usize),
    ) {
        self.sprite().portrait(app, paper, area);
    }
    pub(crate) fn paint(
        &self,
        app: &App,
        paper: &mut Canvas,
        (x, y, width): (usize, usize, usize),
        selected: bool,
    ) {
        let end = (x + width).min(paper.width());
        let sprite = self.sprite();
        let show_figure = width >= 22;
        for (dy, line) in sprite.rows(app).iter().enumerate() {
            if selected {
                paper.band(x, y + dy, width, SELECTED);
                paper.text(x, y + dy, end, "▌", SUCCESS, true);
            }
            if show_figure {
                paper.text(x + 1, y + dy, end, line, sprite.ink(app), false);
            }
        }
        let left = x + if show_figure { 6 } else { 1 };
        let right = end.saturating_sub(1);
        let (status, tone) = self.status(app);
        let tail = cell_width(&status).max(10).min(right.saturating_sub(left));
        let at = right.saturating_sub(tail);
        let label_end = at.saturating_sub(1);
        let elapsed = right.saturating_sub(cell_width(&self.elapsed));
        let name_end = right.saturating_sub(cell_width(&self.elapsed).max(7) + 1);
        paper.text(
            left,
            y,
            name_end,
            &trim_cells(&self.name, name_end.saturating_sub(left)),
            TEXT,
            true,
        );
        paper.text(elapsed.max(left), y, right, &self.elapsed, LABEL, false);
        paper.text(
            left,
            y + 1,
            label_end,
            &trim_cells(&self.label, label_end.saturating_sub(left)),
            LABEL,
            false,
        );
        paper.text(
            right.saturating_sub(cell_width(&status)).max(at),
            y + 1,
            right,
            &status,
            tone,
            false,
        );
    }
}

#[derive(Clone, Copy, Default)]
struct Count {
    n: u64,
    exact: bool,
}
impl Count {
    fn at_least(n: u64, exact: bool) -> Self {
        Self { n, exact }
    }
    fn total(self, other: Self) -> Self {
        Self {
            n: self.n.saturating_add(other.n),
            exact: self.exact && other.exact,
        }
    }
    fn text(self) -> String {
        match (self.exact, self.n) {
            (true, n) => n.to_string(),
            (false, 0) => "?".into(),
            (false, n) => format!("{n}+"),
        }
    }
}

pub(crate) struct Roster {
    pub entries: Vec<Entry>,
    pub active: String,
    pub finished: String,
    pub failed: String,
    pub running_agents: String,
    pub running_shells: String,
    pub waiting: String,
    pub paused: String,
    pub stale: bool,
    pub issue: Option<String>,
}

fn one_line(text: &str) -> String {
    safe(&text.split_whitespace().collect::<Vec<_>>().join(" "))
}
pub(crate) fn task_elapsed(task: &Value, now: u64) -> Option<u64> {
    let start = task["runStartedAt"].as_u64().or_else(|| {
        task["time"]["created"]
            .as_u64()
            .filter(|_| task["run"] == 1)
    })?;
    let end = if task["state"] == "running" && task["stoppedRecovery"]["itemID"].is_null() {
        now
    } else {
        task["time"]["updated"].as_u64()?
    };
    end.checked_sub(start)
}
fn duration(millis: Option<u64>) -> String {
    let Some(seconds) = millis.map(|d| d / 1000) else {
        return "—".to_owned();
    };
    match seconds {
        0..=59 => format!("{seconds}s"),
        60..=3599 => format!("{}m {:02}s", seconds / 60, seconds % 60),
        3600..=86399 => format!("{}h {:02}m", seconds / 3600, seconds / 60 % 60),
        _ => format!("{}d {}h", seconds / 86400, seconds / 3600 % 24),
    }
}
fn command_title(command: &str) -> String {
    let mut parts = command.split_whitespace();
    let tool = parts
        .next()
        .unwrap_or("")
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("");
    let safe_word = |word: &str| {
        !word.is_empty()
            && word
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    if !safe_word(tool) || tool.starts_with("ses_") {
        return "Shell command".into();
    }
    if matches!(
        tool,
        "cargo" | "bun" | "git" | "npm" | "pnpm" | "yarn" | "go" | "make" | "rustup"
    ) && let Some(sub) = parts.next().filter(|s| safe_word(s) && !s.starts_with('-'))
    {
        return format!("{tool} {sub}");
    }
    tool.to_owned()
}

struct Work<'a> {
    page: Option<&'a crate::composer::Page>,
    agents: Vec<&'a Value>,
    shells: Vec<&'a crate::shell::Shell>,
    complete: bool,
    stale: bool,
    issue: Option<String>,
}
impl<'a> Work<'a> {
    fn current(app: &'a App) -> Self {
        let parent = app.id.as_deref();
        let page = app
            .composer
            .page
            .as_ref()
            .filter(|p| Some(p.parent.as_str()) == parent);
        let mut agents: Vec<&Value> = Vec::new();
        let mut by_id = BTreeMap::new();
        if let Some(page) = page {
            for task in &page.tasks {
                let Some(id) = field(task, "sessionID") else {
                    continue;
                };
                if field(task, "parentID") != parent
                    || Some(id) == parent
                    || crate::switcher::suppressed(app, id)
                {
                    continue;
                }
                let key = |t: &Value| {
                    (
                        t["run"].as_u64(),
                        t["revision"].as_u64(),
                        !operations::active(t["state"].as_str().unwrap_or_default()),
                    )
                };
                let index = *by_id.entry(id).or_insert(agents.len());
                if index == agents.len() {
                    agents.push(task)
                } else if key(task) > key(agents[index]) {
                    agents[index] = task
                }
            }
        }
        let complete = page.is_some_and(|p| {
            p.top
                && !p.has_page(true)
                && !p.has_page(false)
                && p.summary["total"].as_u64() == Some(agents.len() as u64)
        });
        let family = app.shell_sync.retained_family
            || parent.is_some_and(|view| {
                crate::shell::family_root(&app.shell_sync.known, view).is_some()
            });
        let mut shells: Vec<&crate::shell::Shell> = Vec::new();
        let mut seen = BTreeMap::new();
        for shell in &app.shells {
            if parent.is_none()
                || (!family && Some(shell.owner.as_str()) != parent)
                || crate::switcher::suppressed(app, &shell.owner)
                || field(&shell.info, "id").is_some_and(|id| id != shell.id)
                || field(&shell.info["metadata"], "sessionID")
                    .is_some_and(|owner| owner != shell.owner)
            {
                continue;
            }
            let index = *seen
                .entry((&shell.owner, &shell.id))
                .or_insert(shells.len());
            if index == shells.len() {
                shells.push(shell)
            } else if shells[index].status() == "running" && shell.status() != "running" {
                shells[index] = shell
            }
        }
        let issue = app
            .session_sync_error
            .as_deref()
            .or_else(|| app.composer.task_error())
            .or(app.shell_list_error.as_deref())
            .map(safe);
        let stale = !app.online
            || !app.fresh
            || app.shell_sync.retained_family
            || issue.is_some()
            || (page.is_some() && !app.composer.tasks_ready());
        Self {
            page,
            agents,
            shells,
            complete,
            stale,
            issue,
        }
    }
    fn count(&self, key: &str, predicate: impl Fn(&str) -> bool) -> Count {
        let n = self
            .agents
            .iter()
            .filter(|task| field(task, "state").is_some_and(&predicate))
            .count() as u64;
        let exact = self
            .page
            .and_then(|p| p.summary[key].as_u64())
            .filter(|&m| m >= n);
        if self.complete {
            Count::at_least(n, true)
        } else {
            Count::at_least(exact.unwrap_or(n), exact.is_some())
        }
    }
}

impl Roster {
    pub(crate) fn counts(app: &App) -> Self {
        Self::project(app, false)
    }
    pub(crate) fn read(app: &App) -> Self {
        Self::project(app, true)
    }
    fn project(app: &App, details: bool) -> Self {
        let work = Work::current(app);
        let active = work.count("active", operations::active);
        let total = work.count("total", |_| true);
        let completed = Count::at_least(
            if total.exact && active.exact {
                total.n.saturating_sub(active.n)
            } else {
                work.agents
                    .iter()
                    .filter(|task| field(task, "state").is_some_and(|s| !operations::active(s)))
                    .count() as u64
            },
            total.exact && active.exact && total.n >= active.n,
        );
        let commands = work
            .shells
            .iter()
            .filter(|s| s.status() == "running")
            .count() as u64;
        let running = Count::at_least(
            commands,
            matches!(app.shell_coverage, Coverage::Complete | Coverage::History),
        );
        let history = app.shell_coverage == Coverage::Complete;
        let finished = Count::at_least(work.shells.len() as u64 - commands, history);
        let failed = Count::at_least(
            work.shells
                .iter()
                .filter(|s| shell_state(s) == "Failed")
                .count() as u64,
            history,
        );
        let mut roster = Self {
            entries: Vec::new(),
            active: active.total(running).text(),
            finished: completed.total(finished).text(),
            failed: work.count("failed", |s| s == "failed").total(failed).text(),
            running_agents: work.count("running", |s| s == "running").text(),
            running_shells: running.text(),
            waiting: work.count("waiting", |s| s == "waiting").text(),
            paused: work.count("paused", |s| s == "paused").text(),
            stale: work.stale,
            issue: work.issue,
        };
        if !details {
            return roster;
        }
        let machine = crate::atelier::machine_name(app);
        let now = app.presentation_time();
        let mut names = BTreeMap::<String, Vec<(u64, &str, usize)>>::new();
        for task in work.agents {
            let Some(state) = field(task, "state") else {
                continue;
            };
            let id = field(task, "sessionID").unwrap_or_default();
            let Some(owner) = field(task, "parentID") else {
                continue;
            };
            let created = task["time"]["created"].as_u64();
            let target = Target {
                kind: Kind::Agent,
                id: id.to_owned(),
                owner: owner.to_owned(),
                started: created.unwrap_or_default(),
                run: task["run"].as_u64(),
            };
            let active = operations::active(state);
            let description = field(task, "description").unwrap_or("Assignment not reported");
            let agent = field(task, "agent")
                .filter(|s| !s.trim().is_empty() && !s.starts_with("ses_"))
                .unwrap_or("Subagent");
            let name = one_line(agent);
            names.entry(name.to_lowercase()).or_default().push((
                target.started,
                id,
                roster.entries.len(),
            ));
            let progress = field(&task["question"], "text")
                .or_else(|| field(task, "error"))
                .or_else(|| field(&task["progress"], "text"))
                .or_else(|| field(task, "excerpt"))
                .unwrap_or_default();
            let title = match state {
                "running" => "Running",
                "starting" => "Starting",
                "supervising" => "Supervising",
                "waiting" => "Waiting",
                "paused" => "Paused",
                "cancelling" => "Cancelling",
                "failed" => "Failed",
                "completed" => "Completed",
                "cancelled" => "Cancelled",
                "lost" => "Lost",
                _ => "Unknown",
            };
            roster.entries.push(Entry {
                target,
                revision: task["revision"].as_u64(),
                name,
                label: one_line(description),
                description: safe_multiline(description),
                machine: machine.into(),
                elapsed: duration(task_elapsed(task, now)),
                state: title.into(),
                progress: safe_multiline(progress),
                active,
                running: state == "running",
                held: matches!(state, "waiting" | "paused"),
                protected: if active {
                    None
                } else {
                    app.task_protection(task).map(str::to_owned)
                },
            });
        }
        for group in names.values_mut().filter(|group| group.len() > 1) {
            group.sort_unstable();
            for (ordinal, &(_, _, index)) in group.iter().enumerate() {
                let entry = &mut roster.entries[index];
                entry.name.push_str(&format!(" {:02}", ordinal + 1));
            }
        }
        for shell in work.shells {
            let state = shell_state(shell);
            let running = state == "Running";
            let start = shell.info["time"]["started"].as_u64();
            let end = if running {
                Some(now)
            } else {
                shell.info["time"]["completed"].as_u64()
            };
            let target = Target {
                kind: Kind::Shell,
                owner: shell.owner.clone(),
                id: shell.id.clone(),
                started: start.unwrap_or_default(),
                run: None,
            };
            let progress = if let Some(code) = shell.info["exit"].as_i64() {
                format!("Exit {code}")
            } else {
                String::new()
            };
            roster.entries.push(Entry {
                target,
                revision: None,
                name: command_title(shell.command()),
                label: one_line(&shell.label),
                description: safe_multiline(shell.command()),
                machine: field(&shell.info, "cwd")
                    .filter(|cwd| !cwd.is_empty())
                    .map_or_else(
                        || machine.to_owned(),
                        |cwd| format!("{machine} · {}", safe(cwd)),
                    ),
                elapsed: duration(
                    start
                        .zip(end)
                        .and_then(|(start, end)| end.checked_sub(start)),
                ),
                state: state.into(),
                progress,
                active: running,
                running,
                held: false,
                protected: None,
            });
        }
        roster
    }
}
fn shell_state(shell: &crate::shell::Shell) -> &'static str {
    match shell.status() {
        "running" => "Running",
        "killed" | "stopped" => "Stopped",
        "cancelled" => "Cancelled",
        "timeout" | "failed" => "Failed",
        "exited" if shell.info["exit"].as_i64() == Some(0) => "Completed",
        "exited" if shell.info["exit"].is_number() => "Failed",
        "exited" => "Exited",
        _ => "Unknown",
    }
}
