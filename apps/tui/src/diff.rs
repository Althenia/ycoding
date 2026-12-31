use crate::style::{Attribute, Color, ContentStyle};
use crate::{
    chrome::{
        ACTIVE, BACKGROUND, BAD, BORDER, CHROME, CODE, ERROR, GOOD, LABEL, SUBDUED, SUCCESS, TEXT,
    },
    dialog::{self, PANEL, Panel, SELECTED, style},
    highlight::Run,
    terminal::{self, Frame, Ink, Key, Line},
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use unicode_segmentation::UnicodeSegmentation as _;

const SOURCES: [(&str, &str, &str); 4] = [
    ("turn", "This turn", "Show the changes captured in one turn"),
    ("working", "Working tree", "Show current git changes"),
    (
        "branch",
        "Main branch",
        "Show changes compared to main branch",
    ),
    (
        "captured",
        "Captured",
        "Show the changes captured in this Session",
    ),
];
const TITLE: &str = "Compare revisions";
const TAB_START: usize = TITLE.len() + 4;

#[derive(Clone, Copy)]
enum Tab {
    Source(&'static str),
    View(bool),
}

fn tab_places(mode: &str) -> Vec<(usize, String, Tab)> {
    let mut column = TAB_START;
    [
        ("Captured", Tab::Source("captured")),
        ("Working", Tab::Source("working")),
        ("Branch", Tab::Source("branch")),
        ("Split", Tab::View(true)),
        ("Unified", Tab::View(false)),
    ]
    .into_iter()
    .filter(|_| mode != "turn")
    .map(|(name, tab)| {
        if matches!(tab, Tab::View(true)) {
            column += 3;
        }
        let text = format!(" {name} ");
        let at = column;
        column += text.len() + 1;
        (at, text, tab)
    })
    .collect()
}

const HELP: [(&str, &str, &str); 18] = [
    ("diff_close", "Close viewer", "Quit the diff viewer"),
    (
        "diff_switch_focus",
        "Focus file tree",
        "Move keyboard focus between the file tree and patch pane",
    ),
    ("diff_next_hunk", "Next hunk", "Jump to the next diff hunk"),
    (
        "diff_previous_hunk",
        "Previous hunk",
        "Jump to the previous diff hunk",
    ),
    (
        "diff_next_file",
        "Next file",
        "Select the next changed file in file-tree order",
    ),
    (
        "diff_previous_file",
        "Previous file",
        "Select the previous changed file in file-tree order",
    ),
    (
        "diff_toggle_file_tree",
        "Toggle file tree",
        "Show or hide the file tree sidebar",
    ),
    (
        "diff_single_patch",
        "Toggle patches",
        "Switch between one selected patch and all patches",
    ),
    (
        "diff_switch_source",
        "Switch source",
        "Choose turn, working tree, main branch or captured changes",
    ),
    (
        "diff_toggle_view",
        "Toggle view",
        "Switch between split and unified diff layout",
    ),
    (
        "diff_expand_all",
        "Expand all folders",
        "Open every folder in the file tree",
    ),
    (
        "m",
        "Mark reviewed",
        "Record the shown revision of the selected file as reviewed",
    ),
    (
        "w",
        "Needs work",
        "Record that the shown revision of the selected file needs work",
    ),
    ("u", "Undo", "Clear the selected file's review mark"),
    ("y", "Copy patch", "Copy the selected file's shown patch"),
    (
        "o",
        "Open file",
        "Open the selected file in the file viewer",
    ),
    (
        "c",
        "Open conversation",
        "Show the message that changed the selected file",
    ),
    (
        "< >",
        "Change turn",
        "Show the previous or next turn in the turn source",
    ),
];

const TREE: usize = 32;

pub(crate) struct File {
    pub name: String,
    pub patch: String,
    pub additions: u64,
    pub deletions: u64,
    pub status: String,
    pub origin: Option<String>,
}

pub(crate) struct Turn {
    pub label: String,
    pub messages: BTreeSet<String>,
    pub id: String,
}

fn captured_files(groups: &[Value], within: Option<&BTreeSet<String>>) -> Option<Vec<File>> {
    let mut files = Vec::<File>::new();
    for group in groups {
        let origin = group["placementMessageID"].as_str();
        if within.is_some_and(|messages| !origin.is_some_and(|id| messages.contains(id))) {
            continue;
        }
        let name = group["path"].as_str().filter(|name| !name.is_empty())?;
        let status = match group["status"].as_str() {
            Some("created") => "added",
            Some("deleted") => "deleted",
            _ => "modified",
        };
        let patch = group["files"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|file| file["diff"].as_str())
            .flat_map(|diff| diff.lines().skip_while(|line| !line.starts_with("@@")))
            .map(|line| format!("{line}\n"))
            .collect::<String>();
        let additions = group["additions"].as_u64().unwrap_or_default();
        let deletions = group["deletions"].as_u64().unwrap_or_default();
        if let Some(file) = files.iter_mut().find(|file| file.name == name) {
            file.patch.push_str(&patch);
            file.additions += additions;
            file.deletions += deletions;
            if file.status != "added" || status == "deleted" {
                status.clone_into(&mut file.status);
            }
            file.origin = origin.map(str::to_owned);
        } else {
            files.push(File {
                name: name.to_owned(),
                patch,
                additions,
                deletions,
                status: status.to_owned(),
                origin: origin.map(str::to_owned),
            });
        }
    }
    Some(files)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Reviewed,
    NeedsWork,
}

#[derive(Clone)]
pub(crate) struct Mark {
    verdict: Option<Verdict>,
    revision: String,
}

pub(crate) type Marks = BTreeMap<(String, String), Mark>;

impl File {
    fn revision(&self) -> Option<String> {
        (!self.patch.is_empty()).then(|| format!("{}\n{}", self.status, self.patch))
    }
}

pub(crate) enum Load {
    Loading,
    Failed,
    Ready(Vec<File>),
}

pub(crate) struct Diff {
    pub mode: &'static str,
    pub load: Load,
    pub scroll: usize,
    pub marks: Marks,
    pub turns: Vec<Turn>,
    pub turn: usize,
    groups: Vec<Value>,
    tree_visible: bool,
    tree_focused: bool,
    tree_index: usize,
    tree_offset: usize,
    collapsed: BTreeSet<usize>,
    source_choice: Option<usize>,
    help_offset: Option<usize>,
    single: bool,
    single_file: Option<usize>,
    view_override: Option<bool>,
}

pub(crate) enum Outcome {
    None,
    Close,
    Reload,
    Preference(&'static str, Value),
    Copy(String),
    Open(String),
    Conversation(String, Option<String>),
    Notice(&'static str),
}

impl Diff {
    pub(crate) fn new() -> Self {
        Self {
            mode: "working",
            load: Load::Loading,
            scroll: 0,
            marks: BTreeMap::new(),
            turns: Vec::new(),
            turn: 0,
            groups: Vec::new(),
            tree_visible: true,
            tree_focused: false,
            tree_index: 0,
            tree_offset: 0,
            collapsed: BTreeSet::new(),
            source_choice: None,
            help_offset: None,
            single: false,
            single_file: None,
            view_override: None,
        }
    }

    fn captured(&self) -> bool {
        matches!(self.mode, "turn" | "captured")
    }

    fn scope(&self) -> String {
        match self.turns.get(self.turn) {
            Some(turn) if self.mode == "turn" => format!("turn:{}", turn.id),
            _ => self.mode.to_owned(),
        }
    }

    fn rewind(&mut self) {
        self.scroll = 0;
        self.single_file = None;
        self.tree_index = 0;
        self.tree_offset = 0;
        self.collapsed.clear();
        self.tree_focused = false;
    }

    fn show_captured(&mut self) {
        self.rewind();
        let files = if self.mode == "turn" {
            self.turns.get(self.turn).map_or_else(
                || Some(Vec::new()),
                |turn| captured_files(&self.groups, Some(&turn.messages)),
            )
        } else {
            captured_files(&self.groups, None)
        };
        self.load = files.map_or(Load::Failed, Load::Ready);
        self.reconcile_marks();
    }

    pub(crate) fn loaded(&mut self, result: Result<Value, String>) {
        if self.captured()
            && let Some(groups) = result
                .as_ref()
                .ok()
                .and_then(|value| value["data"].as_array())
        {
            self.groups.clone_from(groups);
            self.show_captured();
            return;
        }
        self.rewind();
        let files = result.ok().and_then(|value| {
            value["data"]
                .as_array()?
                .iter()
                .map(|item| {
                    let name = item["file"].as_str()?.to_owned();
                    if name.is_empty() {
                        return None;
                    }
                    Some(File {
                        name,
                        patch: item["patch"].as_str()?.to_owned(),
                        additions: item["additions"].as_u64()?,
                        deletions: item["deletions"].as_u64()?,
                        status: item["status"].as_str()?.to_owned(),
                        origin: None,
                    })
                })
                .collect::<Option<Vec<_>>>()
        });
        self.load = files.map_or(Load::Failed, Load::Ready);
        self.reconcile_marks();
    }

    fn reconcile_marks(&mut self) {
        let Load::Ready(files) = &self.load else {
            return;
        };
        let scope = self.scope();
        self.marks.retain(|(marked, name), mark| {
            if *marked != scope {
                return true;
            }
            let Some(revision) = files
                .iter()
                .find(|file| file.name == *name)
                .and_then(File::revision)
            else {
                return false;
            };
            if mark.revision != revision {
                *mark = Mark {
                    verdict: None,
                    revision,
                };
            }
            true
        });
    }

    fn verdict(&self, name: &str) -> Option<Verdict> {
        self.marks
            .get(&(self.scope(), name.to_owned()))
            .and_then(|mark| mark.verdict)
    }

    fn mark_state(&self, name: &str) -> Option<Option<Verdict>> {
        self.marks
            .get(&(self.scope(), name.to_owned()))
            .map(|mark| mark.verdict)
    }

    fn mark(&mut self, index: usize, verdict: Option<Verdict>) {
        let Some(file) = self.files().get(index) else {
            return;
        };
        let (name, revision) = (file.name.clone(), file.revision());
        if self.verdict(&name).is_some() == verdict.is_some() {
            return;
        }
        let key = (self.scope(), name);
        match (verdict, revision) {
            (None, _) => {
                self.marks.remove(&key);
            }
            (Some(_), Some(revision)) => {
                self.marks.insert(key, Mark { verdict, revision });
            }
            (Some(_), None) => {}
        }
    }

    fn files(&self) -> &[File] {
        match &self.load {
            Load::Ready(files) => files,
            _ => &[],
        }
    }

    pub(crate) fn configured(tree: bool, single: bool, view: Option<bool>) -> Self {
        Self {
            tree_visible: tree,
            single,
            view_override: view,
            ..Self::new()
        }
    }

    fn split_available(&self, width: usize) -> bool {
        let tree = if self.tree_visible(width) {
            TREE + 1
        } else {
            0
        };
        width.saturating_sub(tree + 4) >= 100
    }

    fn split(&self, width: usize) -> bool {
        self.split_available(width) && self.view_override != Some(false)
    }

    fn tree_visible(&self, width: usize) -> bool {
        self.tree_visible && !self.files().is_empty() && width >= TREE + 20
    }

    fn select_tree(&mut self, index: usize, length: usize, page: usize) {
        self.tree_index = index.min(length.saturating_sub(1));
        if self.tree_index < self.tree_offset {
            self.tree_offset = self.tree_index;
        } else if self.tree_index >= self.tree_offset + page {
            self.tree_offset = self.tree_index + 1 - page;
        }
    }

    fn picker_geometry(size: (usize, usize)) -> (usize, usize, usize, usize, usize) {
        let width = dialog::bounded_width(size.0, dialog::PANEL_WIDTH);
        let capacity = dialog::bounded_height(size.1, 12);
        let (header, stride, height) = if capacity >= 12 {
            (3, 2, 12)
        } else {
            (1, 1, capacity.min(SOURCES.len() + 1))
        };
        let (x, y) = dialog::centered_origin(size, width, height);
        (x, y, width, header, stride)
    }

    fn source_key(&mut self, key: &Key, size: (usize, usize), current: usize) -> Outcome {
        let (x, y, width, header, stride) = Self::picker_geometry(size);
        let choice = match key {
            Key::Escape | Key::Char('q') => {
                self.source_choice = None;
                return Outcome::None;
            }
            Key::Up | Key::Char('k') => {
                self.source_choice = Some(current.saturating_sub(1));
                return Outcome::None;
            }
            Key::Down | Key::Char('j') => {
                self.source_choice = Some((current + 1).min(SOURCES.len() - 1));
                return Outcome::None;
            }
            Key::Enter => current,
            Key::Click { row, col } if *col >= x && *col < x + width => {
                let Some(choice) = row
                    .checked_sub(y + header)
                    .filter(|position| header + position < dialog::bounded_height(size.1, 12))
                    .map(|position| position / stride)
                    .filter(|index| *index < SOURCES.len())
                else {
                    return Outcome::None;
                };
                choice
            }
            _ => return Outcome::None,
        };
        self.source_choice = None;
        let mode = SOURCES[choice].0;
        if mode == self.mode {
            return Outcome::None;
        }
        self.mode = mode;
        self.load = Load::Loading;
        Outcome::Reload
    }

    fn source_panel(&self, size: (usize, usize), selected: usize) -> Panel {
        let (x, y, width, header, stride) = Self::picker_geometry(size);
        let blank = || dialog::row(width, Vec::new());
        let title = dialog::row(
            width,
            vec![(3, "Switch source".into(), style(TEXT, PANEL, true))],
        );
        let mut lines = if header == 3 {
            vec![blank(), title, blank()]
        } else {
            vec![title]
        };
        for (index, (mode, label, description)) in SOURCES.iter().enumerate() {
            let active = index == selected;
            let bg = if active { SELECTED } else { PANEL };
            for (part, text) in [*label, *description].into_iter().take(stride).enumerate() {
                let mut cells = Vec::new();
                if active {
                    cells.push((1, "▌".into(), style(ACTIVE, bg, false)));
                }
                if part == 0 && *mode == self.mode {
                    cells.push((5, "●".into(), style(dialog::INFO, bg, false)));
                }
                let ink = if part == 0 { TEXT } else { SUBDUED };
                cells.push((7, text.into(), style(ink, bg, active && part == 0)));
                let mut line = dialog::row(width, cells);
                if active {
                    for (span, _) in &mut line.spans {
                        span.background_color = Some(SELECTED);
                    }
                }
                lines.push(line);
            }
        }
        if stride == 2 {
            lines.push(blank());
        }
        lines.truncate(dialog::bounded_height(size.1, 12));
        Panel {
            x,
            y,
            width,
            lines,
            cursor: None,
        }
    }

    fn help_viewport(size: (usize, usize)) -> usize {
        dialog::bounded_height(size.1, size.1)
            .min(size.1.saturating_sub(size.1 / 4))
            .saturating_sub(6)
    }

    fn help_columns(width: usize) -> (usize, usize, usize) {
        let key = 2.min(width / 4);
        let action = key + (width / 5).clamp(1, 5);
        let description = action + (width / 3).clamp(1, 22);
        (key, action, description)
    }

    fn help_rows(width: usize, keymap: &crate::keymap::Keymap) -> Vec<Line> {
        let (key, action, description) = Self::help_columns(width);
        let plain = style(dialog::TEXT, PANEL, false);
        let subdued = style(dialog::SUBDUED, PANEL, false);
        let available = width.saturating_sub(description + key);
        let mut rows = Vec::new();
        for (binding, label, summary) in HELP {
            if !rows.is_empty() {
                rows.push(dialog::row(width, Vec::new()));
            }
            let display = keymap.display(binding);
            let shortcut = match (binding, display.as_str()) {
                ("m" | "w" | "u" | "y" | "o" | "c" | "< >", _) => binding,
                ("diff_close", "escape, q") => "q",
                (_, "") => "-",
                _ => display.split(", ").next().unwrap_or("-"),
            };
            let upper = shortcut
                .strip_prefix("shift+")
                .filter(|letter| letter.len() == 1 && letter.as_bytes()[0].is_ascii_lowercase())
                .map(str::to_ascii_uppercase);
            let shortcut = upper.as_deref().unwrap_or(shortcut);
            for (index, text) in crate::projects::wrap(summary, available)
                .into_iter()
                .enumerate()
            {
                let mut cells = Vec::new();
                if index == 0 {
                    cells.push((key, terminal::trim_cells(shortcut, action - key), plain));
                    cells.push((
                        action,
                        terminal::trim_cells(label, description - action),
                        plain,
                    ));
                }
                cells.push((description, text, subdued));
                rows.push(dialog::row(width, cells));
            }
        }
        rows
    }

    fn help_panel(size: (usize, usize), offset: usize, keymap: &crate::keymap::Keymap) -> Panel {
        let width = dialog::bounded_width(size.0, dialog::PANEL_WIDTH);
        let (key, action, description) = Self::help_columns(width);
        let blank = || dialog::row(width, Vec::new());
        let subdued = style(dialog::SUBDUED, PANEL, false);
        let title = style(dialog::TEXT, PANEL, true);
        let mut lines = vec![
            blank(),
            dialog::row(
                width,
                vec![
                    (
                        key,
                        terminal::trim_cells("Diff shortcuts", width.saturating_sub(key + 5)),
                        title,
                    ),
                    (width.saturating_sub(key + 3), "esc".into(), subdued),
                ],
            ),
            blank(),
            dialog::row(
                width,
                vec![
                    (key, terminal::trim_cells("Key", action - key), subdued),
                    (
                        action,
                        terminal::trim_cells("Action", description - action),
                        subdued,
                    ),
                    (description, "Description".into(), subdued),
                ],
            ),
            blank(),
        ];
        let available = Self::help_viewport(size);
        let rows = Self::help_rows(width, keymap);
        let offset = offset.min(rows.len().saturating_sub(available));
        lines.extend(rows.into_iter().skip(offset).take(available));
        lines.push(blank());
        lines.truncate(dialog::bounded_height(size.1, size.1));
        Panel {
            x: 0,
            y: 0,
            width,
            lines,
            cursor: None,
        }
        .centered(size)
    }

    /// Whether the help or the source picker covers the patches.
    pub(crate) fn overlay_open(&self) -> bool {
        self.source_choice.is_some() || self.help_offset.is_some()
    }

    pub(crate) fn bound_key(
        &mut self,
        key: &Key,
        size: (usize, usize),
        keymap: &crate::keymap::Keymap,
    ) -> Outcome {
        if self.source_choice.is_some() {
            return self.key(key, size);
        }
        if let Some(offset) = self.help_offset {
            let width = dialog::bounded_width(size.0, dialog::PANEL_WIDTH);
            let page = Self::help_viewport(size).max(1);
            let maximum = Self::help_rows(width, keymap).len().saturating_sub(page);
            self.help_offset = match key {
                Key::Escape => None,
                Key::Up => Some(offset.saturating_sub(1)),
                Key::Down => Some((offset + 1).min(maximum)),
                Key::PageUp => Some(offset.saturating_sub(page)),
                Key::PageDown => Some((offset + page).min(maximum)),
                _ => Some(offset.min(maximum)),
            };
            return Outcome::None;
        }
        keymap
            .diff_key(key)
            .map_or(Outcome::None, |key| self.key(&key, size))
    }

    pub(crate) fn key(&mut self, key: &Key, size: (usize, usize)) -> Outcome {
        if let Some(selected) = self.source_choice {
            return self.source_key(key, size, selected);
        }
        let tab = match key {
            Key::Char('1') => Some(Tab::Source("captured")),
            Key::Char('2') => Some(Tab::Source("working")),
            Key::Char('3') => Some(Tab::Source("branch")),
            Key::Click { row: 0, col } if self.mode != "turn" && size.0 >= 90 => {
                tab_places(self.mode)
                    .into_iter()
                    .find(|(column, text, _)| {
                        (*column..*column + terminal::cell_width(text)).contains(col)
                    })
                    .map(|(_, _, tab)| tab)
            }
            _ => None,
        };
        match tab {
            Some(Tab::Source(mode)) if mode != self.mode => {
                self.mode = mode;
                self.load = Load::Loading;
                return Outcome::Reload;
            }
            Some(Tab::View(split))
                if self.split_available(size.0) && split != self.split(size.0) =>
            {
                self.view_override = Some(split);
                self.scroll = 0;
                return Outcome::Preference("view", if split { "split" } else { "unified" }.into());
            }
            Some(_) => return Outcome::None,
            None => {}
        }
        let rows = self.rows(size.0);
        let visible = self.visual_rows(&rows, size.0);
        let page = size.1.saturating_sub(6).max(1);
        let max = visible.len().saturating_sub(page);
        let tree_page = size.1.saturating_sub(5).max(1);
        let tree = self
            .tree_visible(size.0)
            .then(|| visible_tree(self.files(), &self.collapsed));
        let focused = self.tree_focused && tree.is_some();
        let current_file = visible
            .iter()
            .take(self.scroll + 1)
            .rev()
            .find_map(|(at, _)| {
                if let Row::Header(index) = &rows[*at] {
                    Some(*index)
                } else {
                    None
                }
            });
        if let Some(tree) = &tree {
            if matches!(key, Key::Tab | Key::BackTab) {
                self.tree_focused = !focused;
                if self.tree_focused
                    && let Some(at) = tree
                        .iter()
                        .position(|(_, _, file, _)| file.is_some() && *file == current_file)
                {
                    self.select_tree(at, tree.len(), tree_page);
                }
                return Outcome::None;
            }
            let clicked = match key {
                Key::Click { row, col } if *col < TREE && *row >= 2 && *row < tree_page + 2 => {
                    let at = self.tree_offset + *row - 2;
                    (at < tree.len()).then_some(at)
                }
                _ => None,
            };
            if let Some(at) = clicked {
                self.tree_focused = true;
                self.select_tree(at, tree.len(), tree_page);
            }
            if clicked.is_some() || focused && matches!(key, Key::Enter | Key::Char(' ')) {
                if let Some((_, _, Some(file), _)) = tree.get(self.tree_index) {
                    if self.single {
                        self.single_file = Some(*file);
                        self.scroll = 0;
                    } else if let Some(at) = visible.iter().position(
                        |(index, _)| matches!(&rows[*index], Row::Header(item) if item == file),
                    ) {
                        self.scroll = at.min(max);
                    }
                } else if let Some((_, _, None, id)) = tree.get(self.tree_index) {
                    if !self.collapsed.remove(id) {
                        self.collapsed.insert(*id);
                    }
                    self.scroll = self.scroll.min(
                        self.visual_rows(&self.rows(size.0), size.0)
                            .len()
                            .saturating_sub(page),
                    );
                }
                return Outcome::None;
            }
            if focused {
                if matches!(key, Key::Left | Key::Right | Key::Char('E')) {
                    if let Some((depth, _, file, id)) = tree.get(self.tree_index) {
                        match key {
                            Key::Left if file.is_none() && !self.collapsed.contains(id) => {
                                self.collapsed.insert(*id);
                                self.scroll = self.scroll.min(
                                    self.visual_rows(&self.rows(size.0), size.0)
                                        .len()
                                        .saturating_sub(page),
                                );
                            }
                            Key::Left => {
                                if let Some(parent) = tree[..self.tree_index]
                                    .iter()
                                    .rposition(|(parent_depth, ..)| parent_depth < depth)
                                {
                                    self.select_tree(parent, tree.len(), tree_page);
                                }
                            }
                            Key::Right if file.is_none() && !self.collapsed.remove(id) => {
                                self.select_tree(self.tree_index + 1, tree.len(), tree_page);
                            }
                            Key::Char('E') => {
                                self.collapsed.clear();
                                let expanded = visible_tree(self.files(), &self.collapsed);
                                if let Some(at) =
                                    expanded.iter().position(|(_, _, _, node)| node == id)
                                {
                                    self.select_tree(at, expanded.len(), tree_page);
                                }
                            }
                            _ => {}
                        }
                    }
                    return Outcome::None;
                }
                let selection = match key {
                    Key::Up | Key::Char('k') => Some(self.tree_index.saturating_sub(1)),
                    Key::Down | Key::Char('j') => Some(self.tree_index + 1),
                    Key::PageUp => Some(self.tree_index.saturating_sub(tree_page)),
                    Key::PageDown => Some(self.tree_index + tree_page),
                    Key::Home => Some(0),
                    Key::End => Some(tree.len().saturating_sub(1)),
                    _ => None,
                };
                if let Some(selection) = selection {
                    self.select_tree(selection, tree.len(), tree_page);
                    return Outcome::None;
                }
            }
        }
        match key {
            Key::Char('?') => {
                self.help_offset = Some(0);
                return Outcome::None;
            }
            Key::Escape | Key::Char('q') => return Outcome::Close,
            Key::Char('b') => {
                self.tree_visible = !self.tree_visible;
                self.tree_focused = false;
                self.scroll = 0;
                return Outcome::Preference("tree", self.tree_visible.into());
            }
            Key::Char('s') => {
                self.single = !self.single;
                if self.single {
                    self.single_file = current_file;
                    self.scroll = 0;
                } else {
                    let rows = self.rows(size.0);
                    let visible = self.visual_rows(&rows, size.0);
                    self.scroll = visible.iter()
                        .position(|(at, _)| matches!(&rows[*at], Row::Header(index) if Some(*index) == self.single_file))
                        .unwrap_or(0)
                        .min(visible.len().saturating_sub(page));
                }
                return Outcome::Preference("single", self.single.into());
            }
            Key::Char('v') if self.split_available(size.0) => {
                let split = !self.split(size.0);
                self.view_override = Some(split);
                self.scroll = 0;
                return Outcome::Preference("view", if split { "split" } else { "unified" }.into());
            }
            Key::Char(direction @ ('n' | 'p')) if self.single => {
                let order = visible_tree(self.files(), &self.collapsed)
                    .into_iter()
                    .filter_map(|(_, _, file, _)| file)
                    .collect::<Vec<_>>();
                let at = order
                    .iter()
                    .position(|index| Some(*index) == current_file)
                    .unwrap_or(0);
                let next = if *direction == 'n' {
                    at + 1
                } else {
                    at.saturating_sub(1)
                };
                if let Some(index) = order.get(next) {
                    self.single_file = Some(*index);
                    self.scroll = 0;
                }
            }
            Key::Char('d') => {
                self.source_choice = SOURCES.iter().position(|(mode, ..)| *mode == self.mode);
                return Outcome::None;
            }
            Key::Up | Key::Char('k') => self.scroll = self.scroll.saturating_sub(1),
            Key::Down | Key::Char('j') => self.scroll = (self.scroll + 1).min(max),
            Key::PageUp => self.scroll = self.scroll.saturating_sub(page),
            Key::PageDown => self.scroll = (self.scroll + page).min(max),
            Key::Wheel { up: true, .. } => self.scroll = self.scroll.saturating_sub(3),
            Key::Wheel { up: false, .. } => self.scroll = (self.scroll + 3).min(max),
            Key::Home => self.scroll = 0,
            Key::End => self.scroll = max,
            Key::Char(symbol @ ('n' | 'p' | ']' | '[')) => {
                let marks = visible
                    .iter()
                    .enumerate()
                    .filter(|(_, (at, _))| match symbol {
                        'n' | 'p' => matches!(&rows[*at], Row::Header(_)),
                        _ => matches!(&rows[*at], Row::Header(_) | Row::Hunk),
                    })
                    .map(|(at, _)| at)
                    .collect::<Vec<_>>();
                let next = if matches!(symbol, 'n' | ']') {
                    marks.iter().find(|at| **at > self.scroll).copied()
                } else {
                    marks.iter().rev().find(|at| **at < self.scroll).copied()
                };
                if let Some(at) = next {
                    self.scroll = at.min(max);
                }
            }
            Key::Char(direction @ ('<' | '>')) if self.mode == "turn" => {
                let turn = if *direction == '<' {
                    self.turn.saturating_sub(1)
                } else {
                    (self.turn + 1).min(self.turns.len().saturating_sub(1))
                };
                if turn != self.turn && matches!(self.load, Load::Ready(_)) {
                    self.turn = turn;
                    self.show_captured();
                }
            }
            Key::Char(action @ ('y' | 'o' | 'c')) => {
                let current = if focused {
                    tree.as_ref()
                        .and_then(|tree| tree.get(self.tree_index))
                        .and_then(|(_, _, file, _)| *file)
                } else {
                    current_file
                };
                let Some(file) = current.and_then(|index| self.files().get(index)) else {
                    return Outcome::Notice("Select a changed file first");
                };
                return match action {
                    'y' if file.patch.is_empty() => {
                        Outcome::Notice("This file has no patch to copy")
                    }
                    'y' => Outcome::Copy(file.patch.clone()),
                    'o' if file.status == "deleted" => {
                        Outcome::Notice("This file was deleted and cannot be opened")
                    }
                    'o' => Outcome::Open(file.name.clone()),
                    _ => Outcome::Conversation(file.name.clone(), file.origin.clone()),
                };
            }
            Key::Char(action @ ('m' | 'w' | 'u')) => {
                let current = if focused {
                    tree.as_ref()
                        .and_then(|tree| tree.get(self.tree_index))
                        .and_then(|(_, _, file, _)| *file)
                } else {
                    current_file
                };
                if let Some(index) = current {
                    let verdict = match action {
                        'm' => Some(Verdict::Reviewed),
                        'w' => Some(Verdict::NeedsWork),
                        _ => None,
                    };
                    self.mark(index, verdict);
                }
            }
            _ => {}
        }
        Outcome::None
    }

    fn highlight(
        &self,
        files: &[File],
        rows: &[Row],
        theme: &str,
        right: bool,
    ) -> Vec<Option<Vec<Run>>> {
        let mut texts: Vec<Vec<&str>> = vec![Vec::new(); files.len()];
        let mut owner = None;
        let places = rows
            .iter()
            .map(|row| match row {
                Row::Header(index) => {
                    owner = Some(*index);
                    None
                }
                Row::Line(_, _, text) => owner.map(|file| {
                    texts[file].push(text);
                    (file, texts[file].len() - 1)
                }),
                Row::Split(left, next) => {
                    let (_, _, text) = (if right { next } else { left }).as_ref()?;
                    owner.map(|file| {
                        texts[file].push(text);
                        (file, texts[file].len() - 1)
                    })
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        let styled = files
            .iter()
            .zip(texts)
            .map(|(file, lines)| {
                if self.verdict(&file.name) == Some(Verdict::Reviewed) {
                    return None;
                }
                crate::highlight::lines(
                    crate::highlight::path(&file.name)?,
                    &lines.join("\n"),
                    theme,
                )
            })
            .collect::<Vec<_>>();
        places
            .into_iter()
            .map(|place| {
                let (file, line) = place?;
                styled[file].as_ref()?.get(line).cloned()
            })
            .collect()
    }

    fn rows(&self, width: usize) -> Vec<Row> {
        let mut rows = Vec::new();
        let split = self.split(width);
        let files = self.files();
        let mut order = visible_tree(files, &self.collapsed)
            .into_iter()
            .filter_map(|(_, _, file, _)| file)
            .collect::<Vec<_>>();
        if self.single {
            order = self
                .single_file
                .or_else(|| order.first().copied())
                .into_iter()
                .collect();
        }
        for (position, index) in order.into_iter().enumerate() {
            let file = &files[index];
            if position > 0 {
                rows.push(Row::Rule);
            }
            rows.push(Row::Header(index));
            rows.push(Row::Rule);
            if file.patch.is_empty() {
                rows.push(Row::Empty);
                continue;
            }
            let (mut old, mut new) = (0u64, 0u64);
            let mut first = true;
            let mut previous = Vec::new();
            let mut next = Vec::new();
            for line in file.patch.lines() {
                if let Some(rest) = line.strip_prefix("@@") {
                    flush_split(&mut rows, &mut previous, &mut next);
                    (old, new) = hunk(rest);
                    if !first {
                        rows.push(Row::Hunk);
                    }
                    first = false;
                    continue;
                }
                if first {
                    continue;
                }
                // The pinned DiffRenderable paints each tab as two cells.
                let text = || line.get(1..).unwrap_or_default().replace('\t', "  ");
                match line.as_bytes().first() {
                    Some(b'+') => {
                        if split {
                            next.push((new, '+', text()));
                        } else {
                            rows.push(Row::Line(new, '+', text()));
                        }
                        new += 1;
                    }
                    Some(b'-') => {
                        if split {
                            previous.push((old, '-', text()));
                        } else {
                            rows.push(Row::Line(old, '-', text()));
                        }
                        old += 1;
                    }
                    Some(b'\\') => {}
                    _ => {
                        if split {
                            flush_split(&mut rows, &mut previous, &mut next);
                            rows.push(Row::Split(
                                Some((old, ' ', text())),
                                Some((new, ' ', text())),
                            ));
                        } else {
                            rows.push(Row::Line(new, ' ', text()));
                        }
                        old += 1;
                        new += 1;
                    }
                }
            }
            flush_split(&mut rows, &mut previous, &mut next);
        }
        rows
    }

    fn visual_rows(&self, rows: &[Row], width: usize) -> Vec<(usize, usize)> {
        let start = if self.tree_visible(width) {
            TREE + 1
        } else {
            0
        };
        let room = width - start;
        let half = room.div_ceil(2);
        let lines = |(number, _, text): &DiffLine, columns| {
            wrap_count(text, patch_text_width(*number, columns))
        };
        rows.iter()
            .enumerate()
            .flat_map(|(at, row)| {
                let count = match row {
                    Row::Line(number, _, text) => wrap_count(text, patch_text_width(*number, room)),
                    Row::Split(old, new) => old
                        .as_ref()
                        .map_or(1, |line| lines(line, half))
                        .max(new.as_ref().map_or(1, |line| lines(line, room - half))),
                    _ => 1,
                };
                (0..count).map(move |part| (at, part))
            })
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn render(&self, size: (usize, usize), theme: &str) -> Frame {
        self.render_with_keys(size, theme, &crate::keymap::Keymap::default())
    }

    pub(crate) fn render_with_keys(
        &self,
        (width, height): (usize, usize),
        theme: &str,
        keymap: &crate::keymap::Keymap,
    ) -> Frame {
        let tree = self.tree_visible(width);
        let mut lines = Vec::new();
        let label = match self.mode {
            "branch" => "main branch".to_owned(),
            "captured" => "captured".to_owned(),
            "turn" => self.turns.get(self.turn).map_or_else(
                || "turn".to_owned(),
                |turn| {
                    format!(
                        "turn {}/{} · {}",
                        self.turn + 1,
                        self.turns.len(),
                        terminal::safe(&turn.label)
                    )
                },
            ),
            _ => "working tree".to_owned(),
        };
        let mut header = vec![(1, TITLE.to_owned(), style(TEXT, BACKGROUND, true))];
        let tabs = tab_places(self.mode);
        if self.mode == "turn" || width < 90 {
            header.push((
                TAB_START,
                terminal::trim_cells(&label, width.saturating_sub(TAB_START + 10)),
                style(LABEL, BACKGROUND, false),
            ));
        } else {
            let split = self.split(width);
            for (column, text, tab) in tabs {
                let selected = match tab {
                    Tab::Source(mode) => mode == self.mode,
                    Tab::View(wanted) => wanted == split,
                };
                let ink = if selected {
                    style(ACTIVE, SELECTED, true)
                } else {
                    style(LABEL, BACKGROUND, false)
                };
                header.push((column, text, ink));
            }
        }
        if let Load::Ready(files) = &self.load {
            let count = format!(
                "{} file{}",
                files.len(),
                if files.len() == 1 { "" } else { "s" }
            );
            header.push((
                width.saturating_sub(terminal::cell_width(&count)),
                count,
                style(LABEL, BACKGROUND, false),
            ));
        }
        lines.push(row(width, header));
        let rule = |joint: &str| {
            if tree {
                format!(
                    "{}{joint}{}",
                    "─".repeat(TREE),
                    "─".repeat(width - TREE - 1)
                )
            } else {
                "─".repeat(width)
            }
        };
        lines.push(row(
            width,
            vec![(0, rule("┬"), style(BORDER, BACKGROUND, false))],
        ));
        let body = height.saturating_sub(5);
        match &self.load {
            Load::Loading => lines.push(row(
                width,
                vec![(1, "Loading diff…".into(), style(SUBDUED, BACKGROUND, false))],
            )),
            Load::Failed => lines.push(row(
                width,
                vec![(
                    1,
                    "Could not load diff. Reopen the diff viewer to try again.".into(),
                    style(ERROR, BACKGROUND, false),
                )],
            )),
            Load::Ready(files) if files.is_empty() => lines.push(row(
                width,
                vec![(
                    1,
                    match self.mode {
                        "turn" => "No captured changes in this turn",
                        "captured" => "No captured changes in this Session",
                        _ => "No changes to show",
                    }
                    .into(),
                    style(SUBDUED, BACKGROUND, false),
                )],
            )),
            Load::Ready(files) => {
                let left = if tree { TREE + 1 } else { 0 };
                let tree_rows = if tree {
                    tree_rows(files, &|name| self.mark_state(name), &self.collapsed)
                } else {
                    Vec::new()
                };
                let rows = self.rows(width);
                let visible = self.visual_rows(&rows, width);
                let start = self.scroll.min(
                    visible
                        .len()
                        .saturating_sub(height.saturating_sub(6).max(1)),
                );
                let painted = self.highlight(files, &rows, theme, false);
                let painted_right = if self.split(width) {
                    self.highlight(files, &rows, theme, true)
                } else {
                    Vec::new()
                };
                for at in 0..body {
                    let mut cells = Vec::new();
                    let tree_at = self.tree_offset + at;
                    if let Some(entry) = tree_rows.get(tree_at) {
                        let selected = self.tree_focused && self.tree_index == tree_at;
                        entry.paint(&mut cells, selected);
                    }
                    let place = visible.get(start + at);
                    let item = place.map(|(index, _)| &rows[*index]);
                    let continuation = place.map_or(0, |(_, part)| *part);
                    let runs = place.and_then(|(index, _)| painted[*index].as_deref());
                    let joint = if matches!(item, Some(Row::Rule)) {
                        "├"
                    } else {
                        "│"
                    };
                    if tree {
                        cells.push((TREE, joint.into(), style(BORDER, BACKGROUND, false)));
                    }
                    let room = width - left;
                    match item {
                        Some(Row::Rule) => {
                            cells.push((left, "─".repeat(room), style(BORDER, BACKGROUND, false)))
                        }
                        Some(Row::Header(index)) => {
                            let file = &files[*index];
                            let reviewed = self.verdict(&file.name) == Some(Verdict::Reviewed);
                            let fg = |color| if reviewed { SUBDUED } else { color };
                            let add = format!("+{}", file.additions);
                            let del = format!("-{}", file.deletions);
                            let end = width - 1;
                            let del_at = end - del.len();
                            let add_at = del_at - 1 - add.len();
                            let mut name = terminal::safe(&file.name);
                            let mut note = None;
                            if let Some(state) = self.mark_state(&file.name) {
                                let (mut label, color) = match state {
                                    Some(Verdict::Reviewed) => ("Reviewed", SUCCESS),
                                    Some(Verdict::NeedsWork) => ("Needs work", ERROR),
                                    None => ("File changed since review · mark retired.", LABEL),
                                };
                                if add_at < left + 19 + terminal::cell_width(label) {
                                    label = "Mark retired";
                                }
                                let at = add_at.saturating_sub(terminal::cell_width(label) + 2);
                                name = terminal::trim_cells(&name, at.saturating_sub(left + 2));
                                note =
                                    Some((at, label.to_owned(), style(color, BACKGROUND, false)));
                            }
                            cells.push((left + 1, name, style(fg(TEXT), BACKGROUND, !reviewed)));
                            cells.extend(note);
                            cells.push((add_at, add, style(fg(SUCCESS), BACKGROUND, false)));
                            cells.push((del_at, del, style(fg(ERROR), BACKGROUND, false)));
                        }
                        Some(Row::Hunk) => {
                            cells.push((left + 1, "⋯".into(), style(LABEL, BACKGROUND, false)))
                        }
                        Some(Row::Empty) => cells.push((
                            left + 1,
                            "No patch available for this file.".into(),
                            style(SUBDUED, BACKGROUND, false),
                        )),
                        Some(Row::Line(number, sign, text)) => {
                            patch_line(
                                &mut cells,
                                left,
                                width,
                                (*number, *sign, text),
                                runs,
                                continuation,
                            );
                        }
                        Some(Row::Split(old, new)) => {
                            let center = left + room.div_ceil(2);
                            if let Some((number, sign, text)) = old {
                                patch_line(
                                    &mut cells,
                                    left,
                                    center,
                                    (*number, *sign, text),
                                    runs,
                                    continuation,
                                );
                            }
                            if let Some((number, sign, text)) = new {
                                let runs =
                                    place.and_then(|(index, _)| painted_right[*index].as_deref());
                                patch_line(
                                    &mut cells,
                                    center,
                                    width,
                                    (*number, *sign, text),
                                    runs,
                                    continuation,
                                );
                            }
                        }
                        None => {}
                    }
                    lines.push(row(width, cells));
                }
            }
        }
        while lines.len() < height.saturating_sub(3) {
            let mut cells = Vec::new();
            if tree {
                cells.push((TREE, "│".into(), style(BORDER, BACKGROUND, false)));
            }
            lines.push(row(width, cells));
        }
        lines.truncate(height.saturating_sub(3));
        lines.push(row(
            width,
            vec![(0, rule("┴"), style(BORDER, BACKGROUND, false))],
        ));
        let display = |name| keymap.display(name);
        let pair = |first, second| {
            [display(first), display(second)]
                .into_iter()
                .filter(|key| !key.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        };
        let hints = [
            if !self.tree_visible {
                (display("diff_toggle_file_tree"), "show file tree", "tree")
            } else if tree && self.tree_focused {
                (display("diff_switch_focus"), "focus patches", "patches")
            } else {
                (display("diff_switch_focus"), "focus file tree", "tree")
            },
            ("m".into(), "mark reviewed", "reviewed"),
            ("w".into(), "needs work", "rework"),
            ("u".into(), "undo", "undo"),
            (pair("diff_next_file", "diff_previous_file"), "file", "file"),
            (pair("diff_next_hunk", "diff_previous_hunk"), "hunk", "hunk"),
            (display("diff_switch_source"), "switch source", "source"),
            (display("diff_help"), "all", "all"),
        ];
        lines.push(key_row(width, &hints));
        let own = |letter: char, key: &str| {
            if keymap.user_bound(&crate::terminal::Key::Char(letter)) {
                String::new()
            } else {
                key.to_owned()
            }
        };
        let mut actions = vec![
            ("y".into(), "copy patch", "copy"),
            ("o".into(), "open file", "open"),
            ("c".into(), "open conversation", "chat"),
            (own('r', "r"), "restore changes", "restore"),
            (own('g', "g"), "open review", "review"),
        ];
        if self.mode == "turn" {
            actions.push(("< >".into(), "turn", "turn"));
        }
        lines.push(key_row(width, &actions));
        while lines.len() < height {
            lines.push(row(width, Vec::new()));
        }
        lines.truncate(height);
        let mut frame = Frame {
            width,
            lines,
            cursor: None,
        };
        if let Some(selected) = self.source_choice {
            dialog::overlay(&mut frame, self.source_panel((width, height), selected));
        } else if let Some(offset) = self.help_offset {
            dialog::overlay(
                &mut frame,
                Self::help_panel((width, height), offset, keymap),
            );
        }
        frame
    }
}

/// One row of key hints, in the short wording when the long one would drop a key.
fn key_row(width: usize, hints: &[(String, &str, &str)]) -> Line {
    let shown = || hints.iter().filter(|(key, ..)| !key.is_empty());
    let long = shown()
        .map(|(key, long, _)| crate::terminal::cell_width(key) + long.len() + 3)
        .sum::<usize>()
        <= width + 1;
    let mut cells = Vec::new();
    let mut at = 1;
    for (key, full, short) in shown() {
        let title = if long { full } else { short };
        let key_width = crate::terminal::cell_width(key);
        let span = key_width + 1 + title.len();
        if at + span > width {
            break;
        }
        let review = match *full {
            "mark reviewed" => Some(SUCCESS),
            "needs work" => Some(ERROR),
            _ => None,
        };
        cells.push((
            at,
            key.clone(),
            style(review.unwrap_or(TEXT), BACKGROUND, true),
        ));
        cells.push((
            at + key_width + 1,
            (*title).to_owned(),
            style(review.unwrap_or(SUBDUED), BACKGROUND, review.is_some()),
        ));
        at += span + 2;
    }
    row(width, cells)
}

enum Row {
    Header(usize),
    Rule,
    Hunk,
    Empty,
    Line(u64, char, String),
    Split(Option<DiffLine>, Option<DiffLine>),
}

type DiffLine = (u64, char, String);

fn flush_split(rows: &mut Vec<Row>, previous: &mut Vec<DiffLine>, next: &mut Vec<DiffLine>) {
    let count = previous.len().max(next.len());
    let mut previous = previous.drain(..);
    let mut next = next.drain(..);
    rows.extend((0..count).map(|_| Row::Split(previous.next(), next.next())));
}

fn patch_text_width(number: u64, width: usize) -> usize {
    width.saturating_sub(number.to_string().len() + 4)
}

fn wrap_count(text: &str, width: usize) -> usize {
    let text = terminal::safe(text);
    let mut rows = 1;
    let mut used = 0;
    for grapheme in text.graphemes(true) {
        let cells = terminal::cell_width(grapheme);
        if cells > width {
            continue;
        }
        if used + cells > width {
            rows += 1;
            used = 0;
        }
        used += cells;
    }
    rows
}

fn wrap_runs<'a, T: Copy + PartialEq>(
    runs: impl IntoIterator<Item = (&'a str, T)>,
    width: usize,
) -> Vec<Vec<(String, T)>> {
    let mut rows = vec![Vec::<(String, T)>::new()];
    let mut used = 0;
    for (text, style) in runs {
        let text = terminal::safe(text);
        for grapheme in text.graphemes(true) {
            let cells = terminal::cell_width(grapheme);
            if cells > width {
                continue;
            }
            if used + cells > width {
                rows.push(Vec::new());
                used = 0;
            }
            let row = rows.last_mut().expect("initial wrapped row");
            if let Some((existing, _)) = row.last_mut().filter(|(_, previous)| *previous == style) {
                existing.push_str(grapheme);
            } else {
                row.push((grapheme.to_owned(), style));
            }
            used += cells;
        }
    }
    rows
}

fn patch_line(
    cells: &mut Vec<(usize, String, ContentStyle)>,
    left: usize,
    right: usize,
    (number, sign, text): (u64, char, &str),
    runs: Option<&[Run]>,
    continuation: usize,
) {
    let (fill, mark) = match sign {
        '+' => (GOOD, SUCCESS),
        '-' => (BAD, ERROR),
        _ => (CHROME, LABEL),
    };
    let room = patch_text_width(number, right - left);
    let wrapped = if let Some(runs) = runs {
        wrap_runs(
            runs.iter().map(|(text, ink)| {
                let mut cell =
                    crate::theme::semantic_style(style(ink.fg, ink.bg.unwrap_or(fill), ink.bold));
                if ink.italic {
                    cell.attributes.set(Attribute::Italic);
                }
                if ink.underline {
                    cell.attributes.set(Attribute::Underlined);
                }
                (text.as_str(), cell)
            }),
            room,
        )
    } else {
        wrap_runs([(text, style(CODE, fill, false))], room)
    };
    let Some(line) = wrapped.into_iter().nth(continuation) else {
        return;
    };
    let at = left + 2 + number.to_string().len();
    if continuation == 0 {
        cells.push((left, format!(" {number} "), style(LABEL, fill, false)));
        cells.push((at, format!("{sign} "), style(mark, fill, false)));
    } else {
        cells.push((left, " ".repeat(at + 2 - left), style(LABEL, fill, false)));
    }
    let mut column = at + 2;
    for (text, style) in line {
        let size = terminal::cell_width(&text);
        cells.push((column, text, style));
        column += size;
    }
    cells.push((
        column,
        " ".repeat(right.saturating_sub(column)),
        style(TEXT, fill, false),
    ));
}

fn hunk(rest: &str) -> (u64, u64) {
    let start = |prefix: char| {
        rest.split_whitespace()
            .find_map(|part| part.strip_prefix(prefix))
            .and_then(|part| part.split(',').next())
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(1)
            .max(1)
    };
    (start('-'), start('+'))
}

struct TreeEntry {
    prefix: String,
    name: String,
    ink: Color,
    status: String,
}

impl TreeEntry {
    fn paint(&self, cells: &mut Vec<(usize, String, ContentStyle)>, selected: bool) {
        let bg = if selected { SELECTED } else { BACKGROUND };
        let at = terminal::cell_width(&self.prefix);
        if selected {
            cells.push((0, "›".into(), style(ACTIVE, bg, true)));
            cells.push((
                1,
                self.prefix.chars().skip(1).collect(),
                style(LABEL, bg, false),
            ));
        } else {
            cells.push((0, self.prefix.clone(), style(LABEL, bg, false)));
        }
        cells.push((at, self.name.clone(), style(self.ink, bg, selected)));
        if selected {
            let end = at + terminal::cell_width(&self.name);
            let space = TREE.saturating_sub(end + terminal::cell_width(&self.status));
            cells.push((
                end,
                format!("{}{}", " ".repeat(space), self.status),
                style(SUBDUED, bg, false),
            ));
        } else if !self.status.is_empty() {
            cells.push((TREE - 2, self.status.clone(), style(SUBDUED, bg, false)));
        }
    }
}

struct Node {
    name: String,
    file: Option<usize>,
    children: Vec<usize>,
}

type TreeRow = (usize, String, Option<usize>, usize);

fn flatten(files: &[File]) -> Vec<TreeRow> {
    let mut nodes: Vec<Node> = Vec::new();
    let mut roots = Vec::new();
    let mut directories: Vec<(String, usize)> = Vec::new();
    let mut add = |nodes: &mut Vec<Node>, parent: Option<usize>, name: &str, file| {
        nodes.push(Node {
            name: name.to_owned(),
            file,
            children: Vec::new(),
        });
        let id = nodes.len() - 1;
        match parent {
            Some(parent) => nodes[parent].children.push(id),
            None => roots.push(id),
        }
        id
    };
    for (index, file) in files.iter().enumerate() {
        let segments = file
            .name
            .split('/')
            .filter(|segment| !segment.is_empty())
            .collect::<Vec<_>>();
        let Some((last, parents)) = segments.split_last() else {
            continue;
        };
        let mut parent = None;
        for (depth, segment) in parents.iter().enumerate() {
            let path = parents[..=depth].join("/");
            let id = match directories.iter().find(|(item, _)| *item == path) {
                Some((_, id)) => *id,
                None => {
                    let id = add(&mut nodes, parent, segment, None);
                    directories.push((path, id));
                    id
                }
            };
            parent = Some(id);
        }
        add(&mut nodes, parent, last, Some(index));
    }
    let order = |nodes: &[Node], ids: &mut Vec<usize>| {
        ids.sort_by(|a, b| {
            let key = |id: &usize| (nodes[*id].file.is_some(), nodes[*id].name.clone(), *id);
            key(a).cmp(&key(b))
        })
    };
    order(&nodes, &mut roots);
    for id in 0..nodes.len() {
        let mut children = std::mem::take(&mut nodes[id].children);
        order(&nodes, &mut children);
        nodes[id].children = children;
    }
    let mut flat = Vec::new();
    let mut stack = roots.iter().rev().map(|id| (*id, 0)).collect::<Vec<_>>();
    while let Some((id, depth)) = stack.pop() {
        let node = &nodes[id];
        if node.file.is_some() {
            flat.push((depth, node.name.clone(), node.file, id));
            continue;
        }
        let mut names = vec![node.name.clone()];
        let mut last = id;
        while let [child] = nodes[last].children[..]
            && nodes[child].file.is_none()
        {
            names.push(nodes[child].name.clone());
            last = child;
        }
        flat.push((depth, names.join("/"), None, id));
        stack.extend(
            nodes[last]
                .children
                .iter()
                .rev()
                .map(|child| (*child, depth + 1)),
        );
    }
    flat
}

fn visible_tree(files: &[File], collapsed: &BTreeSet<usize>) -> Vec<TreeRow> {
    let mut hidden_depth = None;
    flatten(files)
        .into_iter()
        .filter(|(depth, _, _, id)| {
            if hidden_depth.is_some_and(|parent| *depth > parent) {
                return false;
            }
            hidden_depth = collapsed.contains(id).then_some(*depth);
            true
        })
        .collect()
}

fn tree_rows(
    files: &[File],
    mark: &dyn Fn(&str) -> Option<Option<Verdict>>,
    collapsed: &BTreeSet<usize>,
) -> Vec<TreeEntry> {
    let flat = visible_tree(files, collapsed);
    let later = |index: usize, depth: usize| {
        flat[index + 1..]
            .iter()
            .find(|(item, ..)| *item <= depth)
            .is_some_and(|(item, ..)| *item == depth)
    };
    flat.iter()
        .enumerate()
        .map(|(index, (depth, name, file, id))| {
            let directory = file.is_none();
            let indentation = (0..*depth)
                .map(|level| {
                    if level == 0 && !later(0, 0) {
                        " "
                    } else if later(index, level) {
                        "│  "
                    } else {
                        "   "
                    }
                })
                .collect::<String>();
            let branch = if index == 0 && *depth == 0 {
                " "
            } else if later(index, *depth) {
                "├─ "
            } else {
                "└─ "
            };
            let marker = if !directory {
                ""
            } else if collapsed.contains(id) {
                "▸ "
            } else {
                "▾ "
            };
            let prefix = terminal::trim_cells(&format!("{indentation}{branch}{marker}"), TREE - 3);
            let at = terminal::cell_width(&prefix);
            let file = file.map(|index| &files[index]);
            let state = file.and_then(|file| mark(&file.name));
            let faded = directory || state == Some(Some(Verdict::Reviewed));
            let status = file.map_or(String::new(), |file| {
                let marker = match file.status.as_str() {
                    "added" => "A",
                    "deleted" => "D",
                    "modified" => "M",
                    _ => "?",
                };
                let check = match state {
                    Some(Some(Verdict::Reviewed)) => "✓",
                    Some(Some(Verdict::NeedsWork)) => "!",
                    Some(None) => "~",
                    None => " ",
                };
                format!("{check}{marker}")
            });
            let name = terminal::trim_cells(&terminal::safe(name), (TREE - 2).saturating_sub(at));
            TreeEntry {
                prefix,
                name,
                ink: if faded { SUBDUED } else { TEXT },
                status,
            }
        })
        .collect()
}

fn row(width: usize, cells: Vec<(usize, String, ContentStyle)>) -> Line {
    let fill = style(TEXT, BACKGROUND, false);
    let mut spans = Vec::new();
    let mut at = 0;
    for (column, text, style) in cells {
        if column >= width || column < at {
            continue;
        }
        if column > at {
            spans.push((fill, " ".repeat(column - at)));
            at = column;
        }
        let text = terminal::trim_cells(&text, width - at);
        at += terminal::cell_width(&text);
        spans.push((style, text));
    }
    if at < width {
        spans.push((fill, " ".repeat(width - at)));
    }
    let mut line = Line::new(
        spans
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<String>(),
        Ink::Normal,
    );
    line.spans = spans;
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const DEFAULT: &str = crate::theme::DEFAULT;

    fn cells(name: &str, rows: usize) -> Vec<String> {
        crate::testing::selection_fixture(&format!("{name}.panel"))
            .lines()
            .skip(1)
            .take(rows * 2)
            .map(str::to_owned)
            .collect()
    }

    fn panel(diff: &Diff, size: (usize, usize), rows: usize) -> Vec<String> {
        crate::testing::encode(&diff.render(size, DEFAULT), (0, 0, size.0, rows))
            .lines()
            .skip(1)
            .map(str::to_owned)
            .collect()
    }

    fn text(frame: &Frame) -> Vec<String> {
        frame
            .lines
            .iter()
            .map(|line| line.text.trim_end().to_owned())
            .collect()
    }

    fn captured_groups() -> Value {
        json!({"data": [
            {"path": "one.txt", "placementMessageID": "msg_a", "status": "created", "additions": 1, "deletions": 0, "files": [{"diff": "--- a/one.txt\n+++ b/one.txt\n@@ -0,0 +1 @@\n+one"}]},
            {"path": "two.txt", "placementMessageID": "msg_b", "status": "modified", "additions": 1, "deletions": 1, "files": [{"diff": "@@ -1 +1 @@\n-old\n+two"}]},
        ]})
    }

    #[test]
    fn diff_marks_and_gutters_follow_the_theme_in_unified_and_split_views() {
        use crate::testing::hex;

        let mut diff = Diff::new();
        diff.loaded(Ok(json!({"data": [{
            "file": "src/app.ts", "patch": "@@ -7 +8 @@\n-old\n+new\n",
            "additions": 1, "deletions": 1, "status": "modified"
        }]})));
        for (theme, light, number, added, good, removed, bad) in [
            (
                DEFAULT, false, "9899ac", "73e3bd", "17302a", "ffb4a1", "381e1b",
            ),
            (
                DEFAULT, true, "5a5d72", "245c3e", "dff3ec", "943700", "fceae4",
            ),
            (
                "high-contrast",
                false,
                "d8d9ed",
                "70ffb0",
                "003322",
                "ffb4a1",
                "400018",
            ),
            (
                "monochrome",
                false,
                "bcbcbc",
                "ffffff",
                "282828",
                "ffffff",
                "252525",
            ),
        ] {
            for (width, next, start) in [(80, 5, 33), (140, 4, 87)] {
                let mut frame = diff.render((width, 24), theme);
                if light {
                    crate::theme::apply_light(&mut frame, theme);
                } else {
                    crate::theme::apply(&mut frame, theme);
                }
                for (y, x, end, sign, ink, fill) in [
                    (
                        4,
                        33,
                        if next == 4 { start } else { width },
                        "-",
                        removed,
                        bad,
                    ),
                    (next, start, width, "+", added, good),
                ] {
                    let line = terminal::cells(&frame.lines[y], width);
                    assert_eq!(hex(line[x + 1].0.foreground_color), number);
                    assert_eq!(line[x + 3].1, sign);
                    assert_eq!(hex(line[x + 3].0.foreground_color), ink);
                    assert!(
                        line[x..end]
                            .iter()
                            .all(|(style, _)| hex(style.background_color) == fill),
                        "{theme} {light} {width} {sign}"
                    );
                }
            }
        }
    }

    #[test]
    fn diff_focus_follows_the_tree_and_both_lines_of_the_source_choice() {
        use crate::testing::{grid, rgb};

        let mut diff = Diff::new();
        diff.loaded(Ok(json!({"data": [{
            "file": "src/app.ts", "patch": "@@ -1 +1 @@\n-old\n+new\n",
            "additions": 1, "deletions": 1, "status": "modified"
        }]})));
        for (size, left, top) in [((110, 50), 6, 19), ((80, 24), 1, 6)] {
            let before = diff.render(size, DEFAULT);
            diff.key(&Key::Tab, size);
            let focused = diff.render(size, DEFAULT);
            let tree = grid(&focused);
            let file = tree.row(3);
            assert_eq!(file[0].symbol(), "›");
            assert_eq!(file[0].fg, rgb(crate::chrome::ACTIVE));
            assert!(
                file[..32]
                    .iter()
                    .all(|cell| cell.bg == rgb(crate::chrome::SELECTED))
            );
            assert_eq!(file[31].symbol(), "M");
            assert_eq!(&file[32..], &grid(&before).row(3)[32..]);
            diff.key(&Key::Char('d'), size);
            diff.key(&Key::Down, size);
            let chooser = grid(&diff.render(size, DEFAULT));
            let current = chooser.row(top + 5);
            assert_eq!(current[left + 5].symbol(), "●");
            assert_eq!(current[left + 1].bg, rgb(crate::chrome::SHEET));
            for y in [top + 7, top + 8] {
                let row = chooser.row(y);
                assert_eq!(row[left + 1].symbol(), "▌");
                assert_eq!(row[left + 1].fg, rgb(crate::chrome::ACTIVE));
                assert!(
                    row[left..size.0 - left]
                        .iter()
                        .all(|cell| cell.bg == rgb(crate::chrome::SELECTED))
                );
                assert_eq!(row[left + 7].bold, y == top + 7);
            }
            diff.key(&Key::Escape, size);
            assert_eq!(diff.render(size, DEFAULT).lines, focused.lines);
            diff.key(&Key::Tab, size);
            assert_eq!(diff.render(size, DEFAULT).lines, before.lines);
        }
    }

    #[test]
    fn diff_empty_and_failed_states_keep_the_complete_header_and_shortcuts() {
        let mut diff = Diff::new();
        for (state, response) in [
            ("empty", Ok(json!({"data": []}))),
            ("error", Err("boom".into())),
        ] {
            diff.loaded(response);
            let name = format!("history-diff-{state}-110x50");
            let expected = crate::testing::selection_fixture(&format!("{name}.panel"));
            let actual = crate::testing::encode(&diff.render((110, 50), DEFAULT), (0, 0, 110, 50));
            let failure = crate::testing::compare(&name, &expected, &actual);
            assert!(failure.is_none(), "{}", failure.unwrap_or_default());
        }
    }

    #[test]
    fn diff_sources_are_turn_working_branch_and_captured_with_their_own_empty_states() {
        let size = (110, 50);
        let mut diff = Diff::new();
        diff.turns = [
            ("msg_a", "Add one"),
            ("msg_b", "Change two"),
            ("msg_c", "Only talk"),
        ]
        .into_iter()
        .map(|(id, label)| Turn {
            id: id.into(),
            label: label.into(),
            messages: BTreeSet::from([id.to_owned()]),
        })
        .collect();
        diff.turn = 1;
        diff.loaded(Ok(json!({"data": []})));
        let shown = |diff: &Diff| text(&diff.render(size, DEFAULT)).join("\n");

        diff.key(&Key::Char('d'), size);
        let picker = shown(&diff);
        let order = ["This turn", "Working tree", "Main branch", "Captured"].map(|label| {
            picker[picker.find("Switch source").unwrap()..]
                .find(label)
                .unwrap()
        });
        assert!(order.is_sorted(), "{picker}");
        diff.key(&Key::Up, size);
        assert!(matches!(diff.key(&Key::Enter, size), Outcome::Reload));
        assert_eq!(diff.mode, "turn");
        diff.loaded(Ok(captured_groups()));
        let turn = shown(&diff);
        assert!(
            turn.contains("turn 2/3 · Change two")
                && turn.contains("two.txt")
                && !turn.contains("one.txt"),
            "{turn}"
        );
        diff.key(&Key::Char('<'), size);
        let first = shown(&diff);
        assert!(
            first.contains("turn 1/3 · Add one")
                && first.contains("one.txt")
                && !first.contains("two.txt"),
            "{first}"
        );
        diff.key(&Key::Char('>'), size);
        diff.key(&Key::Char('>'), size);
        let empty = shown(&diff);
        assert!(
            empty.contains("turn 3/3 · Only talk")
                && empty.contains("No captured changes in this turn"),
            "{empty}"
        );

        diff.key(&Key::Char('d'), size);
        for _ in 0..3 {
            diff.key(&Key::Down, size);
        }
        assert!(matches!(diff.key(&Key::Enter, size), Outcome::Reload));
        assert_eq!(diff.mode, "captured");
        diff.loaded(Ok(captured_groups()));
        let captured = shown(&diff);
        assert!(
            captured.contains("Compare revisions")
                && captured.contains("Captured")
                && captured.contains("2 files")
                && captured.contains("one.txt")
                && captured.contains("two.txt"),
            "{captured}"
        );
        diff.loaded(Ok(json!({"data": []})));
        let none = shown(&diff);
        assert!(
            none.contains("No captured changes in this Session"),
            "{none}"
        );
    }

    #[test]
    fn number_keys_switch_the_compared_source() {
        let size = (110, 50);
        let mut diff = Diff::configured(false, false, Some(false));
        diff.mode = "captured";
        assert!(matches!(diff.key(&Key::Char('1'), size), Outcome::None));
        assert!(matches!(diff.key(&Key::Char('2'), size), Outcome::Reload));
        assert_eq!(diff.mode, "working");
        assert!(matches!(diff.key(&Key::Char('3'), size), Outcome::Reload));
        assert_eq!(diff.mode, "branch");
    }

    #[test]
    fn diff_actions_copy_open_and_trace_the_selected_file() {
        let size = (110, 50);
        let mut diff = Diff::configured(false, false, Some(false));
        diff.mode = "captured";
        diff.loaded(Ok(json!({"data": [captured_groups()["data"][1]]})));
        let footer = text(&diff.render(size, DEFAULT)).join("\n");
        assert!(
            footer.contains("y copy patch  o open file  c open conversation  r restore changes"),
            "{footer}"
        );
        assert!(matches!(
            diff.key(&Key::Char('y'), size),
            Outcome::Copy(patch) if patch == "@@ -1 +1 @@\n-old\n+two\n"
        ));
        assert!(matches!(
            diff.key(&Key::Char('o'), size),
            Outcome::Open(path) if path == "two.txt"
        ));
        assert!(matches!(
            diff.key(&Key::Char('c'), size),
            Outcome::Conversation(path, Some(origin)) if path == "two.txt" && origin == "msg_b"
        ));
        diff.loaded(Ok(json!({"data": []})));
        assert!(matches!(
            diff.key(&Key::Char('y'), size),
            Outcome::Notice("Select a changed file first")
        ));
    }

    #[test]
    fn diff_viewer_lists_patches_with_loading_empty_and_error_states() {
        let mut diff = Diff::new();
        assert_eq!(text(&diff.render((110, 50), DEFAULT))[2], " Loading diff…");
        diff.loaded(Ok(json!({"data": []})));
        let lines = text(&diff.render((110, 50), DEFAULT));
        assert!(lines[0].starts_with(" Compare revisions"), "{}", lines[0]);
        assert!(lines[0].ends_with("0 files"));
        assert_eq!(lines[2], " No changes to show");
        let fixture = |name: &str| {
            crate::testing::selection_fixture(&format!("history-diff-{name}-110x50.panel"))
                .lines()
                .filter_map(|line| line.strip_prefix('|'))
                .take(4)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        assert_eq!(fixture("empty"), lines[..4]);
        diff.loaded(Ok(json!({"data": [{"file": "incomplete.ts"}]})));
        assert!(matches!(diff.load, Load::Failed));
        diff.loaded(Err("boom".into()));
        assert_eq!(
            fixture("error"),
            text(&diff.render((110, 50), DEFAULT))[..4]
        );
        assert_eq!(
            text(&diff.render((110, 50), DEFAULT))[2],
            " Could not load diff. Reopen the diff viewer to try again."
        );
        diff.loaded(Ok(json!({"data": [
            {"file": "src/app.ts", "patch": "diff --git a/src/app.ts b/src/app.ts\n--- a/src/app.ts\n+++ b/src/app.ts\n@@ -1,3 +1,3 @@\n // start\n-const b = 1\n+const b = 2\n // end\n", "additions": 1, "deletions": 1, "status": "modified"},
            {"file": "README.md", "patch": "@@ -0,0 +1,2 @@\n+# Title\n+Body\n", "additions": 2, "deletions": 0, "status": "added"},
        ]})));
        let lines = text(&diff.render((110, 50), DEFAULT));
        assert!(lines[0].ends_with("2 files"));
        assert!(lines[2].starts_with(" ▾ src"));
        assert!(lines[2].ends_with(
            "│ src/app.ts                                                            +1 -1"
        ));
        assert!(lines[4].ends_with("A│ 1   // start"));
        assert!(lines[5].ends_with("│ 2 - const b = 1"));
        assert!(lines[6].ends_with("│ 2 + const b = 2"));
        assert!(lines[9].ends_with(
            "│ README.md                                                             +2 -0"
        ));
        assert!(lines[11].ends_with("│ 1 + # Title"));
        for (size, name) in [
            ((110, 50), "history-diff-110x50"),
            ((80, 24), "history-diff-80x24"),
        ] {
            let expected = crate::testing::selection_fixture(&format!("{name}.panel"))
                .lines()
                .filter_map(|line| line.strip_prefix('|'))
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let actual = text(&diff.render(size, DEFAULT));
            let body = size.1;
            assert_eq!(expected[..body], actual[..body], "{name}");
            let failure = crate::testing::compare(
                name,
                &cells(name, body).join("\n"),
                &panel(&diff, size, body).join("\n"),
            );
            assert!(failure.is_none(), "{}", failure.unwrap_or_default());
            let footer = actual[size.1 - 2..].join("\n");
            for hint in [
                "tab ", "m ", "w ", "u ", "n p ", "] [ ", "d ", "? all", "y ", "o ", "c ", "r ",
                "g ",
            ] {
                assert!(footer.contains(hint), "{name} {hint}:\n{footer}");
            }
        }
        assert!(lines[47].starts_with("────────────────────────────────┴"));
        assert!(lines[48].starts_with(" tab focus file tree"));
        assert!(matches!(
            diff.key(&Key::Char('n'), (110, 12)),
            Outcome::None
        ));
        assert_eq!(diff.scroll, 5);
        assert!(matches!(
            diff.key(&Key::Char('d'), (110, 50)),
            Outcome::None
        ));
        assert!(
            text(&diff.render((110, 50), DEFAULT))
                .iter()
                .any(|row| row.contains("Switch source"))
        );
        assert!(matches!(diff.key(&Key::Escape, (110, 50)), Outcome::None));
        assert_eq!(diff.mode, "working");
        assert!(matches!(
            diff.key(&Key::Char('d'), (110, 50)),
            Outcome::None
        ));
        assert!(matches!(diff.key(&Key::Down, (110, 50)), Outcome::None));
        assert!(matches!(diff.key(&Key::Enter, (110, 50)), Outcome::Reload));
        assert_eq!(diff.mode, "branch");
        assert!(matches!(diff.key(&Key::Escape, (110, 50)), Outcome::Close));
    }

    #[test]
    fn diff_tree_focus_and_click_jump_to_a_file() {
        let mut diff = Diff::new();
        let size = (110, 11);
        let patch = "@@ -1,3 +1,3 @@\n one\n two\n three\n";
        diff.loaded(Ok(json!({"data": [
            {"file": "src/a.ts", "patch": patch, "additions": 0, "deletions": 0, "status": "modified"},
            {"file": "src/b.ts", "patch": patch, "additions": 0, "deletions": 0, "status": "modified"},
            {"file": "src/c.ts", "patch": patch, "additions": 0, "deletions": 0, "status": "modified"},
        ]})));
        diff.key(&Key::Tab, size);
        assert!(diff.tree_focused);
        diff.key(&Key::Down, size);
        diff.key(&Key::Enter, size);
        assert!(
            diff.render(size, DEFAULT).lines[2]
                .text
                .contains("src/b.ts")
        );
        assert!(
            diff.render(size, DEFAULT)
                .lines
                .iter()
                .any(|line| line.text.starts_with("›"))
        );
        diff.key(&Key::Click { row: 3, col: 4 }, size);
        assert!(
            diff.render(size, DEFAULT).lines[2]
                .text
                .contains("src/a.ts")
        );
        diff.key(&Key::Char('b'), size);
        assert!(!diff.tree_focused);
        assert!(!diff.tree_visible(size.0));
        diff.key(&Key::Char('b'), size);
        assert!(diff.tree_visible(size.0));
    }

    #[test]
    fn diff_tree_collapses_nested_folders_and_keeps_the_selection() {
        let mut diff = Diff::new();
        let size = (110, 24);
        diff.loaded(Ok(json!({"data": [
            {"file": "src/nested/a.ts", "patch": "", "additions": 0, "deletions": 0, "status": "modified"},
            {"file": "src/nested/b.ts", "patch": "", "additions": 0, "deletions": 0, "status": "modified"},
            {"file": "src/root.ts", "patch": "", "additions": 0, "deletions": 0, "status": "modified"},
        ]})));
        let has = |diff: &Diff, label: &str| {
            text(&diff.render(size, DEFAULT))
                .iter()
                .any(|line| line.contains(label))
        };
        diff.key(&Key::Click { row: 3, col: 4 }, size);
        assert!(has(&diff, "▸ nested"));
        assert!(!has(&diff, "a.ts"));
        assert!(has(&diff, "src/root.ts"));

        diff.key(&Key::Right, size);
        assert!(has(&diff, "src/nested/a.ts"));
        diff.key(&Key::Right, size);
        assert_eq!(diff.tree_index, 2);
        diff.key(&Key::Left, size);
        assert_eq!(diff.tree_index, 1);
        diff.key(&Key::Char(' '), size);
        assert!(!has(&diff, "a.ts"));
        diff.key(&Key::Char('E'), size);
        assert!(has(&diff, "src/nested/a.ts"));
        assert_eq!(diff.tree_index, 1);
    }

    #[test]
    fn diff_wraps_graphemes_and_scrolls_through_continuations() {
        let mut diff = Diff::configured(false, false, Some(false));
        let size = (26, 9);
        let long = format!("{} {}", "界".repeat(14), "tail after wide text");
        diff.loaded(Ok(json!({"data": [
            {"file": "a.txt", "patch": format!("@@ -1,1 +1,2 @@\n-old\n+{long}\n+last\n"), "additions": 2, "deletions": 1, "status": "modified"},
        ]})));
        let initial = text(&diff.render(size, DEFAULT));
        assert!(initial[5].contains("1 +"));
        diff.key(&Key::PageDown, size);
        let page = text(&diff.render(size, DEFAULT));
        let continued = page[3..5].iter().map(|row| row.trim()).collect::<String>();
        assert!(continued.contains("tail after wide text"));
        assert!(!continued.contains("1 +"));
        diff.key(&Key::End, size);
        assert!(
            text(&diff.render(size, DEFAULT))
                .iter()
                .any(|row| row.contains("2 + last"))
        );
    }

    #[test]
    fn diff_split_uses_patch_width_and_aligns_old_and_new_lines() {
        let files = json!({"data": [
            {"file": "src/a.ts", "patch": "@@ -7,2 +9,3 @@\n-const previous = 1\n+const next = 2\n+const extra = 3\n const keep = 4\n", "additions": 2, "deletions": 1, "status": "modified"},
            {"file": "src/b.ts", "patch": "", "additions": 0, "deletions": 0, "status": "modified"},
        ]});
        let mut diff = Diff::new();
        diff.loaded(Ok(files));
        let narrow = (136, 20);
        let wide = (137, 20);
        assert!(!diff.split(narrow.0));
        assert!(diff.split(wide.0));
        assert!(matches!(diff.key(&Key::Char('v'), narrow), Outcome::None));
        let lines = text(&diff.render(wide, DEFAULT));
        assert!(
            lines
                .iter()
                .any(|line| line.contains("7 - const previous") && line.contains("9 + const next"))
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("10 + const extra") && !line.contains("previous"))
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("8   const keep") && line.contains("11   const keep"))
        );
        assert!(
            matches!(diff.key(&Key::Char('v'), wide), Outcome::Preference("view", value) if value == "unified")
        );
        assert!(!diff.split(wide.0));
        assert!(text(&diff.render(wide, DEFAULT)).iter().all(|line| {
            !(line.contains("7 - const previous") && line.contains("9 + const next"))
        }));
    }

    #[test]
    fn working_diff_tab_cells_match_pinned_bun_in_both_views() {
        let mut diff = Diff::new();
        diff.loaded(Ok(json!({"data": [{
            "file": "app.ts",
            "patch": "--- a/app.ts\n+++ b/app.ts\n@@ -1 +1 @@\n-\texport const value\t= 'old'\n+\texport const value\t= 'new'\n",
            "additions": 1, "deletions": 1, "status": "modified"
        }]})));
        for (width, added_column) in [(145, 90), (146, 91), (88, 34)] {
            let lines = text(&diff.render((width, 24), DEFAULT));
            assert_eq!(diff.split(width), width != 88);
            let locate = |sample| {
                lines
                    .iter()
                    .enumerate()
                    .find_map(|(row, line)| {
                        line.find(sample)
                            .map(|byte| (row, terminal::cell_width(&line[..byte])))
                    })
                    .unwrap_or_else(|| panic!("{width}: missing {sample:?} in {lines:#?}"))
            };
            let (old_row, old_column) = locate("1 -   export const value  = 'old'");
            let (new_row, new_column) = locate("1 +   export const value  = 'new'");
            assert_eq!(old_column, 34);
            assert_eq!(new_column, added_column);
            assert_eq!(old_row == new_row, width != 88);
            assert_eq!(lines[old_row].matches('│').count(), 1);
        }
    }

    #[test]
    fn diff_single_patch_keeps_file_navigation_and_tree_click() {
        let mut diff = Diff::configured(true, true, Some(false));
        let size = (110, 18);
        diff.loaded(Ok(json!({"data": [
            {"file": "src/a.ts", "patch": "@@ -1 +1 @@\n-one\n+two\n", "additions": 1, "deletions": 1, "status": "modified"},
            {"file": "src/b.ts", "patch": "@@ -1 +1 @@\n-three\n+four\n", "additions": 1, "deletions": 1, "status": "modified"},
        ]})));
        let has = |diff: &Diff, label: &str| {
            text(&diff.render(size, DEFAULT))
                .iter()
                .any(|row| row.contains(label))
        };
        assert!(has(&diff, "src/a.ts"));
        assert!(!has(&diff, "src/b.ts"));
        diff.key(&Key::Char('n'), size);
        assert!(!has(&diff, "src/a.ts"));
        assert!(has(&diff, "src/b.ts"));
        diff.key(&Key::Click { row: 3, col: 4 }, size);
        assert!(has(&diff, "src/a.ts"));
        assert!(!has(&diff, "src/b.ts"));
        assert!(
            matches!(diff.key(&Key::Char('s'), size), Outcome::Preference("single", value) if value == false)
        );
        assert!(has(&diff, "src/a.ts") && has(&diff, "src/b.ts"));
    }

    #[test]
    fn review_marks_bind_to_the_shown_revision_reject_repeats_and_undo() {
        for size in [(110, 24), (80, 24)] {
            let change = |patch: &str| {
                Ok(json!({"data": [
                    {"file": "a.txt", "patch": patch, "additions": 1, "deletions": 1, "status": "modified"},
                ]}))
            };
            let header = |diff: &Diff| {
                text(&diff.render(size, DEFAULT))
                    .into_iter()
                    .find(|row| row.contains("a.txt") && row.contains("+1 -1"))
                    .unwrap_or_else(|| panic!("{size:?}: header"))
            };
            let mut diff = Diff::configured(false, false, Some(false));
            diff.loaded(change("@@ -1 +1 @@\n-one\n+two\n"));
            diff.key(&Key::Char('w'), size);
            assert!(header(&diff).contains("Needs work"));
            diff.key(&Key::Char('m'), size);
            assert!(
                header(&diff).contains("Needs work"),
                "a second decision is refused"
            );
            diff.key(&Key::Char('u'), size);
            assert!(!header(&diff).contains("Needs work"));
            diff.key(&Key::Char('m'), size);
            diff.key(&Key::Char('m'), size);
            assert!(
                header(&diff).contains("Reviewed"),
                "a repeated submission keeps the mark"
            );
            diff.loaded(change("@@ -1 +1 @@\n-one\n+two\n"));
            assert!(
                header(&diff).contains("Reviewed"),
                "same revision keeps the mark"
            );
            diff.loaded(change("@@ -1 +1 @@\n-one\n+three\n"));
            assert!(header(&diff).contains("File changed since review · mark retired."));
            diff.loaded(change("@@ -1 +1 @@\n-one\n+two\n"));
            assert!(
                header(&diff).contains("File changed since review"),
                "a retired mark stays retired"
            );
            diff.key(&Key::Char('m'), size);
            assert!(header(&diff).contains("Reviewed"));
            diff.loaded(change(""));
            assert!(!header(&diff).contains("Reviewed"), "no revision, no mark");
            diff.key(&Key::Char('m'), size);
            assert!(!header(&diff).contains("Reviewed"));
        }
    }

    #[test]
    fn github_diff_keyword_uses_selected_mode() {
        let mut diff = Diff::new();
        diff.loaded(Ok(json!({"data": [{
            "file": "src/main.js",
            "patch": "--- a/src/main.js\n+++ b/src/main.js\n@@ -1 +1 @@\n-const old = 1\n+const fresh = 2\n",
            "additions": 1, "deletions": 1, "status": "modified"
        }]})));
        for (light, expected) in [(false, (255, 123, 114)), (true, (207, 34, 46))] {
            let mut frame = diff.render((110, 30), "github");
            if light {
                crate::theme::apply_light(&mut frame, "github");
            } else {
                crate::theme::apply(&mut frame, "github");
            }
            let line = frame
                .lines
                .iter()
                .find(|line| line.text.contains("const fresh"))
                .unwrap();
            let cell = &terminal::cells(line, frame.width)[line.text.find("const").unwrap()];
            assert_eq!(
                cell.0.foreground_color,
                Some(Color::Rgb {
                    r: expected.0,
                    g: expected.1,
                    b: expected.2
                })
            );
        }
    }

    #[test]
    fn diff_viewer_highlights_each_language_like_the_bun_oracle() {
        let mut diff = Diff::new();
        diff.loaded(Ok(json!({"data": [
            {"file": "src/cache.rs", "patch": "--- a/src/cache.rs\n+++ b/src/cache.rs\n@@ -1,3 +1,3 @@\n pub fn warm(map: &mut Vec<u32>) -> bool {\n-    map.is_empty()\n+    map.len() > 0 // warm\n }\n", "additions": 1, "deletions": 1, "status": "modified"},
            {"file": "tools/load.py", "patch": "--- a/tools/load.py\n+++ b/tools/load.py\n@@ -1,2 +1,2 @@\n def load(path):\n-    return None\n+    return open(path).read()\n", "additions": 1, "deletions": 1, "status": "modified"},
            {"file": "tools/config.json", "patch": "--- a/tools/config.json\n+++ b/tools/config.json\n@@ -1,1 +1,1 @@\n-{\"warm\": false}\n+{\"warm\": true, \"count\": 2}\n", "additions": 1, "deletions": 1, "status": "modified"},
            {"file": "run.sh", "patch": "--- a/run.sh\n+++ b/run.sh\n@@ -1,1 +1,1 @@\n-echo \"cold\"\n+echo \"warm $HOME\"\n", "additions": 1, "deletions": 1, "status": "modified"},
        ]})));
        let mut frame = diff.render((110, 50), "dracula");
        crate::theme::apply(&mut frame, "dracula");
        let row = frame
            .lines
            .iter()
            .find(|line| line.text.contains("pub fn warm"))
            .unwrap();
        let painted = crate::terminal::cells(row, 110)
            .into_iter()
            .skip(38)
            .filter(|(_, text)| !text.trim().is_empty())
            .map(|(style, text)| format!("{text}{}", crate::testing::hex(style.foreground_color)))
            .collect::<String>();
        let expected = [
            ("pub", "ff79c6"),
            ("fn", "50fa7b"),
            ("warm", "50fa7b"),
            ("(", "f8f8f2"),
            ("map", "f8f8f2"),
            (":", "ff79c6"),
            ("&", "ff79c6"),
            ("mut", "ff79c6"),
            ("Vec", "8be9fd"),
            ("<", "f8f8f2"),
            ("u32", "ff5555"),
            (">", "f8f8f2"),
            (")", "f8f8f2"),
            ("->", "ff79c6"),
            ("bool", "ff5555"),
            ("{", "f8f8f2"),
        ]
        .iter()
        .flat_map(|(text, color)| text.chars().map(move |ch| format!("{ch}{color}")))
        .collect::<String>();
        assert_eq!(painted, expected);
        let name = "history-diff-languages-110x50";
        let failure = crate::testing::compare(
            name,
            &cells(name, 48).join("\n"),
            &panel(&diff, (110, 50), 48).join("\n"),
        );
        assert!(failure.is_none(), "{}", failure.unwrap_or_default());
    }
}
