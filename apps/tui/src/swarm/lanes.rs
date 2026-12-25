use super::{Node, Outcome, Page};
use crate::{
    projects::{Canvas, ERROR, INFO, QUIET, SELECTED, SUCCESS, TEXT, WARNING, truncate},
    session::App,
    terminal::{Frame, Key},
    wire::field,
};
use unicode_width::UnicodeWidthStr;

const LANES: [(&str, &str); 4] = [
    ("lane-planned", "Planned"),
    ("lane-working", "Working"),
    ("lane-input", "Needs input"),
    ("lane-finished", "Finished"),
];
const COLUMNS: usize = 96;

struct Card {
    key: String,
    session: String,
    lane: usize,
    title: String,
    owner: String,
    openable: bool,
}

struct Owner {
    session: String,
    name: String,
    work: String,
    openable: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Item {
    Lane(usize),
    Card(usize),
    Owner(usize),
}

struct Line {
    x: usize,
    y: usize,
    end: usize,
    text: String,
    ink: crate::style::Color,
    bold: bool,
    item: Option<Item>,
    header: Option<usize>,
}

struct Board {
    cards: Vec<Card>,
    owners: Vec<Owner>,
}

fn node_lane(state: &str) -> usize {
    match state {
        "running" | "supervising" | "cancelling" => 1,
        "waiting" | "blocked" => 2,
        "completed" | "cancelled" | "failed" | "lost" => 3,
        _ => 0,
    }
}

fn task_lane(state: &str) -> usize {
    match state {
        "running" => 1,
        "waiting" => 2,
        "completed" | "failed" | "cancelled" => 3,
        _ => 0,
    }
}

fn noted(name: &str, state: &str) -> String {
    match state {
        "failed" | "lost" | "cancelled" | "blocked" => format!("{name} · {state}"),
        _ => name.to_owned(),
    }
}

fn board(app: &App, nodes: &[Node<'_>]) -> Board {
    let tasks = app
        .rail_swarm
        .as_ref()
        .and_then(|swarm| swarm.data["tasks"].as_array())
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut cards = Vec::new();
    let mut owners = Vec::new();
    for node in nodes {
        let name = crate::terminal::safe(node.row.title);
        let openable = node.row.state != "blocked";
        let held = tasks
            .iter()
            .filter(|task| field(task, "sessionID") == Some(node.row.id))
            .collect::<Vec<_>>();
        for task in &held {
            let state = field(task, "state").unwrap_or_default();
            let waits = node.row.state == "waiting" && state == "running";
            cards.push(Card {
                key: field(task, "taskID").unwrap_or(node.row.id).to_owned(),
                session: node.row.id.to_owned(),
                lane: if waits { 2 } else { task_lane(state) },
                title: crate::terminal::safe(field(task, "title").unwrap_or("Untitled task")),
                owner: noted(&name, state),
                openable,
            });
        }
        if held.is_empty() {
            let lane = node_lane(node.row.state);
            if node.parent.is_none() && lane == 0 {
                continue;
            }
            let above = node.parent.map_or_else(
                || node.row.role.to_owned(),
                |parent| format!("under {}", crate::terminal::safe(nodes[parent].row.title)),
            );
            cards.push(Card {
                key: node.row.id.to_owned(),
                session: node.row.id.to_owned(),
                lane,
                title: name.clone(),
                owner: noted(&above, node.row.state),
                openable,
            });
        }
        let work = held
            .iter()
            .rev()
            .find(|task| task_lane(field(task, "state").unwrap_or_default()) != 3)
            .or(held.last())
            .and_then(|task| field(task, "title"))
            .or(node.row.detail)
            .unwrap_or(node.row.state);
        owners.push(Owner {
            session: node.row.id.to_owned(),
            name,
            work: crate::terminal::safe(work),
            openable,
        });
    }
    Board { cards, owners }
}

impl Board {
    fn items(&self, page: &Page) -> Vec<Item> {
        let mut items = Vec::new();
        for (lane, (name, _)) in LANES.iter().enumerate() {
            if page.is_collapsed(name) {
                items.push(Item::Lane(lane));
                continue;
            }
            items.extend(
                self.cards
                    .iter()
                    .enumerate()
                    .filter(|(_, card)| card.lane == lane)
                    .map(|(index, _)| Item::Card(index)),
            );
        }
        items.extend((0..self.owners.len()).map(Item::Owner));
        items
    }

    fn name(&self, item: Item) -> String {
        match item {
            Item::Lane(lane) => format!("lane:{}", LANES[lane].0),
            Item::Card(index) => format!("card:{}", self.cards[index].key),
            Item::Owner(index) => format!("owner:{}", self.owners[index].session),
        }
    }

    fn target(&self, item: Item) -> Option<(&str, bool)> {
        match item {
            Item::Lane(_) => None,
            Item::Card(index) => Some((
                self.cards[index].session.as_str(),
                self.cards[index].openable,
            )),
            Item::Owner(index) => Some((
                self.owners[index].session.as_str(),
                self.owners[index].openable,
            )),
        }
    }

    fn selected(&self, page: &Page, items: &[Item]) -> Option<Item> {
        page.card
            .as_ref()
            .and_then(|name| items.iter().find(|item| &self.name(**item) == name))
            .or_else(|| {
                items.iter().find(|item| {
                    self.target(**item)
                        .is_some_and(|(id, _)| page.selected.as_deref() == Some(id))
                })
            })
            .or(items.first())
            .copied()
    }

    fn column(&self, page: &Page, lane: usize, x: usize, end: usize) -> Vec<Line> {
        let line = |y, text: String, ink, bold, item, header| Line {
            x,
            y,
            end,
            text,
            ink,
            bold,
            item,
            header,
        };
        let count = self.cards.iter().filter(|card| card.lane == lane).count();
        let collapsed = page.is_collapsed(LANES[lane].0);
        let mark = if collapsed { "▸" } else { "▾" };
        let ink = [TEXT, INFO, WARNING, SUCCESS][lane];
        let mut lines = vec![line(
            0,
            format!("{mark} {} · {count}", LANES[lane].1),
            ink,
            true,
            collapsed.then_some(Item::Lane(lane)),
            Some(lane),
        )];
        if collapsed {
            return lines;
        }
        if count == 0 {
            lines.push(line(1, "  None".into(), QUIET, false, None, None));
        }
        for (at, (index, card)) in self
            .cards
            .iter()
            .enumerate()
            .filter(|(_, card)| card.lane == lane)
            .enumerate()
        {
            let item = Some(Item::Card(index));
            let owner = if card.owner.ends_with("failed") || card.owner.ends_with("lost") {
                ERROR
            } else {
                QUIET
            };
            lines.push(line(
                1 + at * 3,
                format!("  {}", card.title),
                TEXT,
                false,
                item,
                None,
            ));
            lines.push(line(
                2 + at * 3,
                format!("  {}", card.owner),
                owner,
                false,
                item,
                None,
            ));
        }
        lines
    }

    fn owner_lines(&self, x: usize, end: usize) -> Vec<Line> {
        let line = |y, text: String, ink, bold, item| Line {
            x,
            y,
            end,
            text,
            ink,
            bold,
            item,
            header: None,
        };
        let mut lines = vec![line(0, "Owners".into(), TEXT, true, None)];
        if self.owners.is_empty() {
            lines.push(line(1, "  None".into(), QUIET, false, None));
        }
        for (index, owner) in self.owners.iter().enumerate() {
            let item = Some(Item::Owner(index));
            lines.push(line(
                1 + index * 2,
                format!("  {}", owner.name),
                TEXT,
                false,
                item,
            ));
            lines.push(line(
                2 + index * 2,
                format!("  {}", owner.work),
                QUIET,
                false,
                item,
            ));
        }
        lines
    }

    fn layout(
        &self,
        page: &Page,
        (width, height): (usize, usize),
        selected: Option<Item>,
    ) -> Vec<Line> {
        let (top, bottom) = (2, height.saturating_sub(2));
        let room = bottom.saturating_sub(top);
        if width < COLUMNS {
            let mut all = Vec::new();
            let mut at = 0;
            let parts = (0..LANES.len())
                .map(|lane| self.column(page, lane, 2, width - 2))
                .chain([self.owner_lines(2, width - 2)]);
            for part in parts {
                let height = part.iter().map(|line| line.y + 1).max().unwrap_or(0);
                all.extend(part.into_iter().map(|line| Line {
                    y: line.y + at,
                    ..line
                }));
                at += height + 1;
            }
            return window(all, selected, top, room);
        }
        let owners = self.owner_lines(2, width - 2);
        let wanted = owners.iter().map(|line| line.y + 1).max().unwrap_or(0);
        let below = wanted.min((room / 3).max(3));
        let above = room.saturating_sub(below + 1);
        let column = (width - 4) / LANES.len();
        let mut lines = (0..LANES.len())
            .flat_map(|lane| {
                let x = 2 + lane * column;
                let mut cards = self.column(page, lane, x, x + column - 2);
                let header = cards.remove(0);
                let mut shown = window(cards, selected, top, above.saturating_sub(1));
                for line in &mut shown {
                    line.y += 1;
                }
                shown.insert(0, Line { y: top, ..header });
                shown
            })
            .collect::<Vec<_>>();
        let mut owners = owners;
        let header = owners.remove(0);
        let start = top + above + 1;
        lines.push(Line { y: start, ..header });
        lines.extend(window(owners, selected, start + 1, below.saturating_sub(1)));
        lines
    }
}

fn window(lines: Vec<Line>, selected: Option<Item>, top: usize, room: usize) -> Vec<Line> {
    let first = lines.iter().map(|line| line.y).min().unwrap_or(0);
    let total = lines
        .iter()
        .map(|line| line.y + 1 - first)
        .max()
        .unwrap_or(0);
    let last = lines
        .iter()
        .filter(|line| selected.is_some() && line.item == selected)
        .map(|line| line.y - first)
        .max();
    let body = if total > room {
        room.saturating_sub(1)
    } else {
        room
    };
    let scroll = last.map_or(0, |last| (last + 1).saturating_sub(body));
    let hidden = total.saturating_sub(scroll + body);
    let more = (total > room && room > 0).then(|| lines.first().map(|line| (line.x, line.end)));
    let mut shown = lines
        .into_iter()
        .filter(|line| (scroll..scroll + body).contains(&(line.y - first)))
        .map(|line| Line {
            y: top + line.y - first - scroll,
            ..line
        })
        .collect::<Vec<_>>();
    if let Some(Some((x, end))) = more {
        let text = match (scroll, hidden) {
            (0, _) => format!("  ↓ {hidden} more lines"),
            (_, 0) => format!("  ↑ {scroll} more lines"),
            _ => format!("  ↑ {scroll} · ↓ {hidden} more lines"),
        };
        shown.push(Line {
            x,
            y: top + body,
            end,
            text,
            ink: QUIET,
            bold: false,
            item: None,
            header: None,
        });
    }
    shown
}

pub(super) fn render(app: &App, page: &Page, nodes: &[Node<'_>], size: (usize, usize)) -> Frame {
    let (width, height) = size;
    let mut canvas = Canvas::new(size);
    let right = width - 2;
    let board = board(app, nodes);
    let items = board.items(page);
    let selected = board.selected(page, &items);
    canvas.text(2, 0, right, "Swarm board", TEXT, true);
    for line in board.layout(page, size, selected) {
        let marked = selected.is_some() && line.item == selected;
        if marked {
            canvas.band(line.x, line.y, line.end - line.x, SELECTED);
            canvas.text(line.x, line.y, line.end, "▌", INFO, false);
        }
        let room = line.end.saturating_sub(line.x + usize::from(marked));
        let text = truncate(&line.text, room);
        let text = if marked {
            text.strip_prefix(' ').unwrap_or(&text)
        } else {
            &text
        };
        canvas.text(
            line.x + usize::from(marked),
            line.y,
            line.end,
            text,
            line.ink,
            line.bold,
        );
    }
    let hint = [
        "↑↓←→ move · enter open · space collapse · t tree · o office · p processes · esc back",
        "↑↓ move · enter open · t tree · esc back",
        "enter open · esc back",
        "esc back",
    ]
    .into_iter()
    .find(|hint| hint.width() <= right - 2)
    .unwrap_or_default();
    canvas.text(2, height - 1, right, hint, QUIET, false);
    canvas.frame(None)
}

impl Page {
    pub(super) fn board_key(
        &mut self,
        app: &App,
        nodes: &[Node<'_>],
        key: &Key,
        size: (usize, usize),
    ) -> Outcome {
        let board = board(app, nodes);
        let items = board.items(self);
        let selected = board.selected(self, &items);
        let at = selected
            .and_then(|selected| items.iter().position(|item| *item == selected))
            .unwrap_or(0);
        let lane_of = |item: Item| match item {
            Item::Lane(lane) => lane,
            Item::Card(index) => board.cards[index].lane,
            Item::Owner(_) => LANES.len(),
        };
        let open = |item: Item| match board.target(item) {
            Some((id, true)) if app.id.as_deref() == Some(id) => Outcome::Close,
            Some((id, true)) => Outcome::Open(id.to_owned()),
            _ => Outcome::None,
        };
        let next = match key {
            Key::Escape => return Outcome::Close,
            Key::Char('p') => return Outcome::Processes,
            Key::Char('t') => {
                self.lanes = false;
                return Outcome::None;
            }
            Key::Char('o') => {
                self.office = true;
                return Outcome::None;
            }
            Key::Enter => {
                return match selected {
                    Some(Item::Lane(lane)) => {
                        self.toggle_bucket(LANES[lane].0);
                        Outcome::None
                    }
                    Some(item) => open(item),
                    None => Outcome::None,
                };
            }
            Key::Char(' ') => {
                let lane = selected.map(lane_of).filter(|lane| *lane < LANES.len());
                if let Some(lane) = lane {
                    self.toggle_bucket(LANES[lane].0);
                    self.card = Some(format!("lane:{}", LANES[lane].0));
                    if !self.is_collapsed(LANES[lane].0) {
                        self.card = board
                            .cards
                            .iter()
                            .position(|card| card.lane == lane)
                            .map(|index| board.name(Item::Card(index)));
                    }
                }
                return Outcome::None;
            }
            Key::Up | Key::Char('k') | Key::Wheel { up: true, .. } => {
                items.get(at.saturating_sub(1)).copied()
            }
            Key::Down | Key::Char('j') | Key::Wheel { up: false, .. } => items
                .get((at + 1).min(items.len().saturating_sub(1)))
                .copied(),
            Key::Left => selected.and_then(|selected| {
                let lane = lane_of(selected);
                items
                    .iter()
                    .rev()
                    .map(|item| lane_of(*item))
                    .find(|other| *other < lane)
                    .and_then(|other| items.iter().find(|item| lane_of(**item) == other))
                    .copied()
            }),
            Key::Right => selected.and_then(|selected| {
                items
                    .iter()
                    .find(|item| lane_of(**item) > lane_of(selected))
                    .copied()
            }),
            Key::Home => items.first().copied(),
            Key::End => items.last().copied(),
            Key::Click { row, col } => {
                let hit = board
                    .layout(self, size, selected)
                    .into_iter()
                    .find(|line| line.y == *row && (line.x..line.end).contains(col));
                match hit {
                    Some(Line {
                        header: Some(lane), ..
                    }) => {
                        self.toggle_bucket(LANES[lane].0);
                        return Outcome::None;
                    }
                    Some(Line {
                        item: Some(item), ..
                    }) if selected == Some(item) => return open(item),
                    Some(line) => line.item,
                    None => None,
                }
            }
            _ => None,
        };
        if let Some(item) = next {
            self.card = Some(board.name(item));
            if let Some((id, _)) = board.target(item) {
                self.selected = Some(id.to_owned());
            }
        }
        Outcome::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::RailSwarm;
    use serde_json::{Value, json};

    fn app(nodes: Value, tasks: Value) -> App {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/srv/app".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_lead".into()),
        );
        app.online = true;
        let mut swarm = RailSwarm::new("proj".into(), "ses_lead".into(), "ses_lead".into());
        swarm.settle(Ok(json!({"groupID":"proj","nodes":nodes,"tasks":tasks})));
        app.rail_swarm = Some(swarm);
        app
    }

    fn team() -> App {
        let node = |id: &str, title: &str, state: &str| json!({"sessionID":id,"parentSessionID":"ses_lead","title":title,"role":"member","state":state});
        let task = |id: &str, title: &str, session: &str, state: &str| json!({"taskID":id,"title":title,"sessionID":session,"ownerSessionID":"ses_lead","state":state});
        app(
            json!([
                {"sessionID":"ses_lead","title":"Lead","role":"master","state":"idle"},
                node("ses_architect", "Architect", "idle"),
                node("ses_atlas", "Atlas", "running"),
                node("ses_iris", "Iris", "waiting"),
                node("ses_nova", "Nova", "completed"),
            ]),
            json!([
                task("msg_1", "Write notes", "ses_architect", "queued"),
                task("msg_2", "Verify release", "ses_atlas", "running"),
                task("msg_3", "Check voices", "ses_iris", "running"),
                task("msg_4", "Build tests", "ses_nova", "completed"),
            ]),
        )
    }

    fn shown(app: &App, page: &Page, size: (usize, usize)) -> String {
        crate::testing::grid(&super::super::render(app, page, size, 0))
            .rows()
            .join("\n")
    }

    #[test]
    fn each_agent_stands_under_its_state_with_its_task_at_wide_and_narrow_widths() {
        let app = team();
        let page = Page::board(None);
        for size in [(140, 42), (100, 42), (80, 42), (50, 60)] {
            let text = shown(&app, &page, size);
            for expected in [
                "Planned · 1",
                "Working · 1",
                "Needs input · 1",
                "Finished · 1",
                "Write notes",
                "Verify release",
                "Check voices",
                "Build tests",
                "Atlas",
                "Owners",
            ] {
                assert!(text.contains(expected), "{size:?} {expected}:\n{text}");
            }
        }
    }

    #[test]
    fn an_empty_column_says_none_and_agents_without_tasks_keep_their_column() {
        let app = app(
            json!([
                {"sessionID":"ses_lead","title":"Lead","role":"master","state":"idle"},
                {"sessionID":"ses_a","parentSessionID":"ses_lead","title":"Scout","role":"subagent","state":"running"},
            ]),
            json!([]),
        );
        let text = shown(&app, &Page::board(None), (140, 42));
        assert!(
            text.contains("Working · 1") && text.contains("under Lead"),
            "{text}"
        );
        assert!(
            text.contains("Needs input · 0") && text.contains("None"),
            "{text}"
        );
    }

    #[test]
    fn every_one_of_many_agents_can_be_reached_and_opened() {
        let mut nodes =
            vec![json!({"sessionID":"ses_lead","title":"Lead","role":"master","state":"idle"})];
        nodes.extend((0..30).map(|index| {
            json!({"sessionID":format!("ses_{index:02}"),"parentSessionID":"ses_lead","title":format!("Agent {index:02}"),"role":"member","state":"running"})
        }));
        let app = app(Value::Array(nodes), json!([]));
        for size in [(140, 30), (60, 20)] {
            let mut page = Page::board(None);
            for index in 0..30 {
                let text = shown(&app, &page, size);
                assert!(
                    text.contains(&format!("Agent {index:02}")),
                    "{size:?} {index}:\n{text}"
                );
                assert!(matches!(
                    page.key(&app, &Key::Enter, size),
                    Outcome::Open(id) if id == format!("ses_{index:02}")
                ));
                page.key(&app, &Key::Down, size);
            }
        }
    }

    #[test]
    fn space_folds_a_column_and_t_returns_to_the_tree() {
        let app = team();
        let size = (140, 42);
        let mut page = Page::board(None);
        page.key(&app, &Key::Char(' '), size);
        let text = shown(&app, &page, size);
        assert!(text.contains("▸ Planned · 1"), "{text}");
        assert_eq!(text.matches("Write notes").count(), 1, "{text}");
        page.key(&app, &Key::Char(' '), size);
        assert!(shown(&app, &page, size).contains("▾ Planned · 1"));
        page.key(&app, &Key::Right, size);
        assert!(matches!(
            page.key(&app, &Key::Enter, size),
            Outcome::Open(id) if id == "ses_atlas"
        ));
        page.key(&app, &Key::Char('t'), size);
        assert!(!shown(&app, &page, size).contains("Swarm board"));
    }
}
