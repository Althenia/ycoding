use crate::ui::{Intent, Page, Read, State, Team, TeamChild};
use crate::workspace::{INVALID_DATA, WorkspaceError, array, field, integer, text};
use serde_json::Value;
use std::collections::BTreeMap;

pub const TITLE: &str = "Master-Session Team View";
pub const EMPTY: &str = "No direct subagents reported.";
pub const NO_SELECTION: &str = "Select a reported direct child to inspect it.";
pub const NO_BLOCKERS: &str = "No waiting or failed direct subagents in the loaded results.";
pub const OPEN_CHILD: &str = "Open child Session";
pub const COLUMNS: [(&str, &str); 4] = [
    ("assignment", "Assignment"),
    ("model", "Model"),
    ("elapsed", "Elapsed"),
    ("tokens", "Tokens"),
];

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Layout {
    #[default]
    Table,
    Grid,
}

impl Layout {
    pub const ALL: [Self; 2] = [Self::Table, Self::Grid];

    pub fn label(self) -> &'static str {
        match self {
            Self::Table => "Table",
            Self::Grid => "Grid",
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TeamView {
    pub layout: Layout,
    selected: BTreeMap<String, String>,
}

impl TeamView {
    pub fn select(&mut self, team: &Team, child: &str) -> bool {
        if !children(team).any(|item| item.session_id == child) {
            return false;
        }
        self.selected
            .insert(team.session_id.clone(), child.to_owned());
        true
    }

    pub fn selected<'a>(&self, team: &'a Team) -> Option<&'a TeamChild> {
        let chosen = self.selected.get(&team.session_id);
        children(team)
            .find(|item| Some(&item.session_id) == chosen)
            .or_else(|| children(team).next())
    }

    pub fn key(&mut self, team: &Team, key: &str, columns: usize) -> bool {
        let list: Vec<_> = children(team).collect();
        if list.is_empty() {
            return false;
        }
        let current = self
            .selected(team)
            .and_then(|child| {
                list.iter()
                    .position(|item| item.session_id == child.session_id)
            })
            .unwrap_or_default();
        let step = if self.layout == Layout::Grid {
            columns.max(1)
        } else {
            1
        };
        let last = list.len() - 1;
        let next = match (key, self.layout) {
            ("ArrowDown", _) => (current + step).min(last),
            ("ArrowUp", _) => current.saturating_sub(step),
            ("ArrowRight", Layout::Grid) => (current + 1).min(last),
            ("ArrowLeft", Layout::Grid) => current.saturating_sub(1),
            ("Home", _) => 0,
            ("End", _) => last,
            _ => return false,
        };
        let id = list[next].session_id.clone();
        self.select(team, &id)
    }
}

pub(crate) fn current(state: &State) -> Option<(&Team, u64)> {
    if state.page != Page::Team {
        return None;
    }
    let revision = state.connection.revision()?;
    let master = &state.chat.session.as_ref()?.id;
    let team = crate::view::visible(&state.team, Some(revision))?;
    (&team.session_id == master).then_some((team, revision))
}

pub(crate) fn open_child(team: &Team, revision: u64, child: &TeamChild) -> Intent {
    Intent::OpenTeamChild {
        revision,
        master_id: team.session_id.clone(),
        child_id: child.session_id.clone(),
    }
}

pub(crate) fn append(team: &mut Team, mut page: Team) {
    team.paging = Read::Ready(());
    if page.next.is_some() && page.next == team.next {
        team.paging =
            Read::Failed("The backend repeated the same page cursor. Refresh Team.".into());
        page.next = None;
    }
    team.total = page.total;
    team.active = page.active;
    team.next = page.next;
    team.unattributed_shells = page.unattributed_shells;
    if page.costs_error.is_some() {
        team.costs_error = page.costs_error;
    }
    for child in page.children {
        if let Some(prior) = team
            .children
            .iter_mut()
            .find(|row| row.session_id == child.session_id)
        {
            *prior = child;
        } else {
            team.children.push(child);
        }
    }
    for shell in page.shells {
        if let Some(prior) = team.shells.iter_mut().find(|row| row.id == shell.id) {
            *prior = shell;
        } else {
            team.shells.push(shell);
        }
    }
}

pub(crate) fn costs(data: &Value, ids: &[&str]) -> Result<BTreeMap<String, u64>, WorkspaceError> {
    let mut result = BTreeMap::new();
    for row in array(field(data, "tasks")?)? {
        let session = text(row, "sessionID")?;
        if !ids.contains(&session) {
            return Err(INVALID_DATA);
        }
        let tokens = field(field(row, "total")?, "tokens")?;
        let cache = field(tokens, "cache")?;
        let total = [
            integer(tokens, "input")?,
            integer(tokens, "output")?,
            integer(tokens, "reasoning")?,
            integer(cache, "read")?,
            integer(cache, "write")?,
        ]
        .into_iter()
        .try_fold(0u64, u64::checked_add)
        .ok_or(INVALID_DATA)?;
        if result.insert(session.to_owned(), total).is_some() {
            return Err(INVALID_DATA);
        }
    }
    Ok(result)
}

pub fn children(team: &Team) -> impl Iterator<Item = &TeamChild> + Clone {
    team.children.iter()
}

pub fn summary(team: Option<&Team>) -> String {
    match team {
        Some(team) => format!(
            "{} loaded of {} reported direct subagents · {} active",
            count(team.children.len() as u64),
            count(team.total),
            count(team.active)
        ),
        None => "0 loaded · Subagent total not provided · Active count not provided".into(),
    }
}

pub fn blockers(team: &Team) -> Vec<&TeamChild> {
    children(team)
        .filter(|child| matches!(child.status.as_str(), "waiting" | "failed" | "lost"))
        .collect()
}

pub fn blocker_text(child: &TeamChild) -> &str {
    child
        .question
        .as_deref()
        .or(child.progress.as_deref())
        .unwrap_or(&child.title)
}

pub fn agent(child: &TeamChild) -> &str {
    child.agent.as_deref().unwrap_or("Agent not recorded")
}

pub fn state_label(state: &str) -> String {
    let mut chars = state.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

pub fn model(child: &TeamChild) -> String {
    match (&child.provider, &child.model) {
        (Some(provider), Some(model)) => format!("{provider}/{model}"),
        (None, Some(model)) => model.clone(),
        _ => "Model not recorded".into(),
    }
}

pub fn effort(child: &TeamChild) -> Option<String> {
    let parts: Vec<&str> = [child.variant.as_deref(), child.profile.as_deref()]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

pub fn elapsed(child: &TeamChild, now: u64) -> String {
    let Some(created) = child.created else {
        return "Elapsed time not recorded".into();
    };
    let settled = matches!(
        child.status.as_str(),
        "completed" | "failed" | "cancelled" | "lost"
    );
    let end = if settled {
        child.updated.unwrap_or(created)
    } else {
        now
    };
    duration(end.saturating_sub(created))
}

pub fn blockers_label(count: usize) -> String {
    format!("Blockers and escalations · {}", self::count(count as u64))
}

pub fn duration(ms: u64) -> String {
    if ms == 0 {
        return "0 ms".into();
    }
    if ms < 1_000 {
        return format!("{ms} ms");
    }
    if ms < 60_000 {
        let hundredths = (ms + 5) / 10;
        let whole = hundredths / 100;
        let fraction = hundredths % 100;
        return if fraction == 0 {
            format!("{whole} s")
        } else if fraction.is_multiple_of(10) {
            format!("{whole}.{} s", fraction / 10)
        } else {
            format!("{whole}.{fraction:02} s")
        };
    }
    if ms < 3_600_000 {
        return format!("{}m {}s", ms / 60_000, (ms % 60_000 + 500) / 1_000);
    }
    if ms < 86_400_000 {
        return format!("{}h {}m", ms / 3_600_000, ms % 3_600_000 / 60_000);
    }
    format!("{}d {}h", ms / 86_400_000, ms % 86_400_000 / 3_600_000)
}

pub fn count(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn tokens(child: &TeamChild) -> Option<String> {
    child
        .tokens
        .map(|value| format!("{} tokens", crate::companion::compact(value)))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub assignment: String,
    pub model: String,
    pub effort: Option<String>,
    pub elapsed: String,
    pub tokens: Option<String>,
}

pub fn row(child: &TeamChild, now: u64) -> Row {
    Row {
        assignment: child.title.clone(),
        model: model(child),
        effort: effort(child),
        elapsed: elapsed(child, now),
        tokens: tokens(child),
    }
}

pub fn detail(
    master_title: Option<&str>,
    child: &TeamChild,
    now: u64,
) -> Vec<(&'static str, String)> {
    let mut detail = vec![
        (
            "Lineage",
            format!(
                "{} › {}",
                master_title
                    .filter(|title| !title.is_empty())
                    .unwrap_or("Master Session"),
                child.title
            ),
        ),
        ("Agent", agent(child).to_owned()),
        ("State", state_label(&child.status)),
        ("Assignment", child.title.clone()),
        ("Model", model(child)),
    ];
    detail.extend(effort(child).map(|effort| ("Effort / Profile", effort)));
    detail.push(("Elapsed", elapsed(child, now)));
    detail.extend(tokens(child).map(|tokens| ("Tokens", tokens)));
    detail.push((
        "Latest progress",
        child
            .progress
            .clone()
            .unwrap_or_else(|| "Progress not reported".into()),
    ));
    detail.push(("Pending requests", pending(child)));
    detail
}

fn pending(child: &TeamChild) -> String {
    match (child.status.as_str(), &child.question) {
        ("waiting", Some(question)) => question.clone(),
        ("waiting", None) => "Waiting; no question was reported for this child.".into(),
        _ => "No pending question reported.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn child(id: &str, status: &str) -> TeamChild {
        TeamChild {
            session_id: id.into(),
            title: format!("Task {id}"),
            status: status.into(),
            agent: Some("explore".into()),
            model: Some("gpt-5".into()),
            provider: Some("openai".into()),
            created: Some(1_000),
            updated: Some(3_500),
            ..TeamChild::default()
        }
    }

    fn team() -> Team {
        Team {
            session_id: "ses_master".into(),
            total: 1200,
            active: 2,
            children: vec![
                child("ses_a", "running"),
                child("ses_b", "waiting"),
                child("ses_c", "completed"),
                child("ses_d", "failed"),
            ],
            ..Team::default()
        }
    }

    #[test]
    fn table_and_grid_share_one_selection_per_session() {
        let team = team();
        let mut view = TeamView::default();
        assert_eq!(view.selected(&team).unwrap().session_id, "ses_a");
        assert!(view.key(&team, "ArrowDown", 2));
        assert_eq!(view.selected(&team).unwrap().session_id, "ses_b");
        view.layout = Layout::Grid;
        assert_eq!(view.selected(&team).unwrap().session_id, "ses_b");
        assert!(view.key(&team, "ArrowDown", 2));
        assert_eq!(view.selected(&team).unwrap().session_id, "ses_d");
        assert!(view.key(&team, "ArrowLeft", 2));
        assert_eq!(view.selected(&team).unwrap().session_id, "ses_c");
        assert!(view.key(&team, "Home", 2));
        assert_eq!(view.selected(&team).unwrap().session_id, "ses_a");
        assert!(!view.key(&team, "Enter", 2));
        view.layout = Layout::Table;
        assert!(view.key(&team, "End", 2));
        assert!(!view.key(&team, "ArrowRight", 2));
        assert!(!view.select(&team, "ses_missing"));
        assert_eq!(
            open_child(&team, 4, view.selected(&team).unwrap()),
            Intent::OpenTeamChild {
                revision: 4,
                master_id: "ses_master".into(),
                child_id: "ses_d".into()
            }
        );
        let other = Team {
            session_id: "ses_other".into(),
            children: vec![child("ses_x", "running"), child("ses_d", "running")],
            ..Team::default()
        };
        assert_eq!(view.selected(&other).unwrap().session_id, "ses_x");
        assert_eq!(view.selected(&team).unwrap().session_id, "ses_d");
        assert!(!view.key(&Team::default(), "ArrowDown", 1));
    }

    #[test]
    fn summary_blockers_and_detail_match_reported_fields() {
        let team = team();
        assert_eq!(
            summary(Some(&team)),
            "4 loaded of 1,200 reported direct subagents · 2 active"
        );
        assert_eq!(
            summary(None),
            "0 loaded · Subagent total not provided · Active count not provided"
        );
        let blocked: Vec<_> = blockers(&team)
            .iter()
            .map(|child| child.session_id.as_str())
            .collect();
        assert_eq!(blocked, vec!["ses_b", "ses_d"]);
        let mut waiting = team.children[1].clone();
        assert_eq!(blocker_text(&waiting), "Task ses_b");
        waiting.question = Some("Which branch?".into());
        waiting.variant = Some("high".into());
        assert_eq!(blocker_text(&waiting), "Which branch?");
        let detail = detail(Some("Refactor pagination"), &waiting, 61_400);
        assert_eq!(
            detail[0],
            ("Lineage", "Refactor pagination › Task ses_b".into())
        );
        assert_eq!(detail[3].0, "Assignment");
        assert_eq!(detail[2], ("State", "Waiting".into()));
        assert_eq!(detail[4], ("Model", "openai/gpt-5".into()));
        assert_eq!(detail[5], ("Effort / Profile", "high".into()));
        assert_eq!(detail[6], ("Elapsed", "1m 0s".into()));
        assert_eq!(
            detail[7],
            ("Latest progress", "Progress not reported".into())
        );
        assert_eq!(detail[8].1, "Which branch?");
        assert!(
            detail
                .iter()
                .all(|(_, value)| !value.contains("ses_master")),
            "the inspector names Sessions by title, never by identifier: {detail:?}"
        );
        assert_eq!(
            super::detail(None, &waiting, 61_400)[0],
            ("Lineage", "Master Session › Task ses_b".into())
        );
        assert!(
            detail.iter().all(|(label, _)| !label.contains("Tokens")),
            "an unreported token count leaves no label behind: {detail:?}"
        );
        let settled = super::detail(None, &team.children[2], 99_999);
        assert!(
            settled
                .iter()
                .all(|(label, _)| *label != "Effort / Profile"),
            "an unreported effort leaves no label behind: {settled:?}"
        );
        assert_eq!(
            row(&team.children[2], 99_999),
            Row {
                assignment: "Task ses_c".into(),
                model: "openai/gpt-5".into(),
                effort: None,
                elapsed: "2.5 s".into(),
                tokens: None,
            }
        );
        assert_eq!(pending(&team.children[0]), "No pending question reported.");
        assert_eq!(
            pending(&team.children[1]),
            "Waiting; no question was reported for this child."
        );
    }

    #[test]
    fn team_controls_use_the_web_wording() {
        assert_eq!(blockers_label(0), "Blockers and escalations · 0");
        assert_eq!(blockers_label(1_200), "Blockers and escalations · 1,200");
        assert_eq!(OPEN_CHILD, "Open child Session");
    }

    #[test]
    fn durations_follow_the_bun_format() {
        assert_eq!(duration(0), "0 ms");
        assert_eq!(duration(12), "12 ms");
        assert_eq!(duration(1_000), "1 s");
        assert_eq!(duration(1_234), "1.23 s");
        assert_eq!(duration(1_500), "1.5 s");
        assert_eq!(duration(125_400), "2m 5s");
        assert_eq!(duration(3_725_000), "1h 2m");
        assert_eq!(duration(90_061_000), "1d 1h");
        assert_eq!(count(0), "0");
        assert_eq!(count(1_234_567), "1,234,567");
    }

    #[test]
    fn team_pages_update_overlapping_children_and_keep_reported_costs() {
        let data = serde_json::json!({"tasks":[{"sessionID":"ses_second","total":{"tokens":{"input":1000,"output":200,"reasoning":80,"cache":{"read":18,"write":2}}}}]});
        let counts = costs(&data, &["ses_second", "ses_third"]).unwrap();
        assert_eq!(counts.get("ses_second"), Some(&1300));
        assert_eq!(counts.get("ses_third"), None);
        assert!(costs(&data, &["ses_other_team"]).is_err());

        let mut team = Team {
            session_id: "ses_master".into(),
            next: Some("team-next".into()),
            children: vec![
                child("ses_first", "running"),
                child("ses_second", "running"),
            ],
            ..Default::default()
        };
        let mut second = child("ses_second", "completed");
        second.tokens = Some(counts["ses_second"]);
        let page = Team {
            session_id: team.session_id.clone(),
            total: 3,
            active: 1,
            children: vec![second, child("ses_third", "completed")],
            ..Default::default()
        };
        append(&mut team, page);
        assert_eq!(
            summary(Some(&team)),
            "3 loaded of 3 reported direct subagents · 1 active"
        );
        assert_eq!(team.next, None);
        assert_eq!(
            row(&team.children[1], 9_000).tokens.as_deref(),
            Some("1.3K tokens")
        );
        assert_eq!(row(&team.children[2], 9_000).tokens, None);
    }
}
