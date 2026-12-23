mod current;

use crate::keymap::{Keymap, WorkspaceAction};
use crate::{
    projects::{
        BACKGROUND, BORDER, Canvas, ERROR, INFO, PLAIN, QUIET, SELECTED, SELECTED_TEXT, SPINNER,
        TEXT, Track, read, truncate, wrap,
    },
    terminal::{Frame, Key},
    wire,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;
use ycoding_client::{Client, Scope};

#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub project: String,
    pub name: Option<String>,
    pub worktree: String,
    pub directory: String,
    pub strategy: Option<String>,
    pub branch: Option<String>,
    pub sessions: u64,
    pub active: u64,
    pub available: bool,
    pub working: Vec<(bool, String)>,
}

impl Entry {
    pub fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            project: wire::field(value, "projectID")?.to_owned(),
            name: wire::field(value, "projectName").map(str::to_owned),
            worktree: value["projectWorktree"].as_str()?.to_owned(),
            directory: value["directory"].as_str()?.to_owned(),
            strategy: wire::field(value, "strategy").map(str::to_owned),
            branch: wire::field(value, "branch")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned),
            sessions: value["sessions"].as_u64().unwrap_or_default(),
            active: value["timeActive"].as_u64().unwrap_or_default(),
            available: value["available"] == true,
            working: Vec::new(),
        })
    }

    fn branch_label(&self) -> Option<String> {
        let branch = self.branch.as_deref()?;
        let safe = crate::terminal::safe(branch);
        (!safe.is_empty()).then_some(safe)
    }

    fn kind(&self) -> &'static str {
        if self.strategy.is_some() {
            return "copy";
        }
        if self.directory == self.worktree {
            return "main";
        }
        if self.project == "global" {
            return "folder";
        }
        let root = self.worktree.trim_end_matches('/');
        if self
            .directory
            .strip_prefix(root)
            .is_some_and(|rest| rest.starts_with('/') && rest.len() > 1)
        {
            "subdir"
        } else {
            "checkout"
        }
    }

    fn running_line(&self) -> Option<String> {
        let running = self
            .working
            .iter()
            .filter(|(running, _)| *running)
            .map(|(_, label)| label.as_str())
            .collect::<Vec<_>>();
        let shown = running
            .iter()
            .take(2)
            .copied()
            .collect::<Vec<_>>()
            .join("  ");
        match running.len() {
            0 => None,
            1 | 2 => Some(format!("● {shown}")),
            more => Some(format!("● {shown}  +{}", more - 2)),
        }
    }

    fn title(&self) -> String {
        self.name.clone().unwrap_or_else(|| {
            self.worktree
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_owned()
        })
    }
}

fn abbreviate(path: &str, home: Option<&str>) -> String {
    let Some(home) = home
        .map(|home| home.trim_end_matches('/'))
        .filter(|home| !home.is_empty())
    else {
        return path.to_owned();
    };
    if path.trim_end_matches('/') == home {
        return "~".into();
    }
    match path.strip_prefix(home) {
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_owned(),
    }
}

fn relative(then: u64, now: u64) -> String {
    let minutes = now.saturating_sub(then) / 60_000;
    if minutes < 60 {
        return format!("{minutes} min ago");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return format!("{hours} hr ago");
    }
    match hours / 24 {
        1 => "yesterday".into(),
        days => format!("{days} days ago"),
    }
}

fn truncate_left(text: &str, width: usize) -> String {
    let parts = text.graphemes(true).collect::<Vec<_>>();
    if parts.len() <= width {
        return text.to_owned();
    }
    format!("…{}", parts[parts.len() + 1 - width..].concat())
}

pub(crate) struct Recent {
    pub directory: String,
    pub sessions: Vec<String>,
    pub loading: bool,
}

pub(crate) struct Page {
    pub generation: u64,
    pub search: String,
    pub cursor: Option<String>,
}

#[derive(Default)]
pub(crate) struct Load {
    pub page: Option<Page>,
    pub recent: Option<(u64, String)>,
}

pub(crate) enum Outcome {
    None,
    Back,
    Open(String),
    Choose(String),
    Unavailable(String),
    Load(Load),
    DeleteCopy(String, String),
    ForceDeleteCopy(String, String),
    Forget(String, String),
}

struct DirtyCopy {
    project: String,
    directory: String,
    confirmation: crate::confirm::Confirm,
}

pub(crate) struct Workspaces {
    pub owner: String,
    pub entries: Vec<Entry>,
    pub search: String,
    pub loading: bool,
    pub loading_more: bool,
    pub error: bool,
    pub cursor: Option<String>,
    pub selected: usize,
    picked: bool,
    pub recent: Option<Recent>,
    pub armed: Option<(String, String)>,
    pub forgetting: Option<(String, String)>,
    pending_delete: Option<(String, String, Write)>,
    dirty_copy: Option<DirtyCopy>,
    generation: u64,
    recent_generation: u64,
    requested: BTreeSet<String>,
    track: std::cell::Cell<Track>,
}

impl Workspaces {
    pub fn new() -> (Self, Load) {
        let mut state = Self {
            owner: String::new(),
            entries: Vec::new(),
            search: String::new(),
            loading: true,
            loading_more: false,
            error: false,
            cursor: None,
            selected: 0,
            picked: false,
            recent: None,
            armed: None,
            forgetting: None,
            pending_delete: None,
            dirty_copy: None,
            generation: 0,
            recent_generation: 0,
            requested: BTreeSet::new(),
            track: std::cell::Cell::new(Track::default()),
        };
        let load = state.reload();
        (state, load)
    }

    pub(crate) fn searching(search: String) -> (Self, Load) {
        let (mut state, _) = Self::new();
        state.search = search;
        let load = state.reload();
        (state, load)
    }

    fn reload(&mut self) -> Load {
        self.generation += 1;
        self.requested.clear();
        self.cursor = None;
        self.entries.clear();
        self.selected = 0;
        self.picked = false;
        self.loading = true;
        self.error = false;
        Load {
            page: Some(Page {
                generation: self.generation,
                search: self.search.trim().to_owned(),
                cursor: None,
            }),
            recent: None,
        }
    }

    fn typed_folder(&self) -> Option<&str> {
        let text = self.search.trim();
        let path = text.starts_with(['/', '~'])
            || text.starts_with("./")
            || text.starts_with("../")
            || text == "."
            || text == "..";
        (path && !self.picked).then_some(text)
    }

    fn load_recent(&mut self, entry: Option<String>) -> Option<(u64, String)> {
        self.recent_generation += 1;
        let Some(directory) = entry else {
            self.recent = None;
            return None;
        };
        self.recent = Some(Recent {
            directory: directory.clone(),
            sessions: Vec::new(),
            loading: true,
        });
        Some((self.recent_generation, directory))
    }

    fn select(&mut self, delta: isize, details: bool) -> Load {
        let last = self.entries.len().saturating_sub(1) as isize;
        let next = (self.selected as isize + delta).clamp(0, last.max(0)) as usize;
        self.selected = next;
        self.armed = None;
        let mut load = Load::default();
        if details {
            load.recent =
                self.load_recent(self.entries.get(next).map(|entry| entry.directory.clone()));
        }
        if let Some(cursor) = self.cursor.clone()
            && next + 10 >= self.entries.len()
            && self.requested.insert(cursor.clone())
        {
            self.loading_more = true;
            load.page = Some(Page {
                generation: self.generation,
                search: self.search.trim().to_owned(),
                cursor: Some(cursor),
            });
        }
        load
    }

    pub fn apply_page(
        &mut self,
        generation: u64,
        more: bool,
        result: Result<(Vec<Entry>, Option<String>), String>,
        details: bool,
    ) -> Option<(u64, String)> {
        if generation != self.generation {
            return None;
        }
        if more {
            self.loading_more = false;
        } else {
            self.loading = false;
        }
        let Ok((items, cursor)) = result else {
            self.error = true;
            return None;
        };
        let count = items.len();
        if more {
            self.entries.extend(items);
        } else {
            self.entries = items;
        }
        self.cursor = cursor;
        let limit = if more { self.entries.len() } else { count };
        self.selected = self.selected.min(limit.saturating_sub(1));
        if !more && details {
            return self.load_recent(self.entries.first().map(|entry| entry.directory.clone()));
        }
        None
    }

    pub fn apply_recent(
        &mut self,
        generation: u64,
        directory: String,
        result: Result<Vec<String>, String>,
    ) {
        if generation != self.recent_generation {
            return;
        }
        self.recent = Some(Recent {
            directory,
            sessions: result.unwrap_or_default(),
            loading: false,
        });
    }

    pub fn remove(&mut self, project: &str, directory: &str) {
        let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.project == project && entry.directory == directory)
        else {
            return;
        };
        self.entries.remove(index);
        self.selected = self.selected.min(self.entries.len().saturating_sub(1));
        self.recent = None;
    }

    #[cfg(test)]
    pub fn key(&mut self, key: &Key, width: usize, current: &str) -> Outcome {
        self.bound_key(key, Keymap::default().workspace(false, key), width, current)
    }

    pub fn bound_key(
        &mut self,
        key: &Key,
        action: Option<WorkspaceAction>,
        width: usize,
        current: &str,
    ) -> Outcome {
        if let Some(dirty) = &mut self.dirty_copy {
            let confirmation = match key {
                Key::Left => dirty.confirmation.key(&Key::Up),
                Key::Right => dirty.confirmation.key(&Key::Down),
                _ => dirty.confirmation.key(key),
            };
            if let Some(confirmed) = confirmation
                && let Some(dirty) = self.dirty_copy.take()
                && confirmed
                && self.deletable(&dirty.project, &dirty.directory, current)
            {
                self.pending_delete = Some((
                    dirty.project.clone(),
                    dirty.directory.clone(),
                    Write::ForceDeleteCopy,
                ));
                return Outcome::ForceDeleteCopy(dirty.project, dirty.directory);
            }
            return Outcome::None;
        }
        let details = width >= 120;
        if let Some((project, directory)) = self.forgetting.clone() {
            match key {
                Key::Enter => {
                    self.forgetting = None;
                    return Outcome::Forget(project, directory);
                }
                Key::Escape => self.forgetting = None,
                _ => {}
            }
            return Outcome::None;
        }
        let folder = self.typed_folder().map(str::to_owned);
        let selected = self
            .entries
            .get(self.selected)
            .filter(|_| folder.is_none())
            .filter(|entry| entry.directory != current)
            .map(|entry| {
                (
                    entry.project.clone(),
                    entry.directory.clone(),
                    entry.strategy.is_some(),
                )
            });
        match action {
            Some(WorkspaceAction::Delete) => {
                if self.pending_delete.is_some() {
                    return Outcome::None;
                }
                let Some((project, directory, true)) = selected else {
                    return Outcome::None;
                };
                let key = (project, directory);
                if self.armed.as_ref() != Some(&key) {
                    self.armed = Some(key);
                    return Outcome::None;
                }
                self.armed = None;
                self.pending_delete = Some((key.0.clone(), key.1.clone(), Write::DeleteCopy));
                Outcome::DeleteCopy(key.0, key.1)
            }
            Some(WorkspaceAction::Forget) => {
                if let Some((project, directory, _)) = selected {
                    self.forgetting = Some((project, directory));
                }
                Outcome::None
            }
            Some(WorkspaceAction::Back) => Outcome::Back,
            Some(WorkspaceAction::Open) if folder.is_some() => {
                folder.map_or(Outcome::None, Outcome::Choose)
            }
            Some(WorkspaceAction::Open) => match self.entries.get(self.selected) {
                Some(entry) if entry.available => Outcome::Open(entry.directory.clone()),
                Some(entry) => Outcome::Unavailable(entry.directory.clone()),
                None => Outcome::None,
            },
            Some(WorkspaceAction::Refresh) => Outcome::Load(self.reload()),
            Some(WorkspaceAction::AddFolder) => {
                self.search = "~/".into();
                self.picked = false;
                Outcome::Load(self.reload())
            }
            None => match key {
                Key::Down if folder.is_some() => {
                    self.picked = !self.entries.is_empty();
                    Outcome::None
                }
                Key::Up if self.picked && self.selected == 0 => {
                    self.picked = false;
                    Outcome::None
                }
                Key::Up => Outcome::Load(self.select(-1, details)),
                Key::Down => Outcome::Load(self.select(1, details)),
                Key::Char(ch) if !ch.is_control() => {
                    self.search.push(*ch);
                    Outcome::Load(self.reload())
                }
                Key::Paste(text) => {
                    self.search.push_str(&text.replace(['\n', '\r'], " "));
                    Outcome::Load(self.reload())
                }
                Key::Backspace if self.search.pop().is_some() => Outcome::Load(self.reload()),
                _ => Outcome::None,
            },
        }
    }

    #[cfg(test)]
    pub fn render(
        &self,
        size: (usize, usize),
        now: u64,
        current: &str,
        home: Option<&str>,
    ) -> Frame {
        self.render_with_keys(
            size,
            now,
            current,
            home,
            &Keymap::default(),
            crate::ink::step(now),
        )
    }

    pub fn render_with_keys(
        &self,
        size: (usize, usize),
        now: u64,
        current: &str,
        home: Option<&str>,
        keymap: &Keymap,
        tick: usize,
    ) -> Frame {
        let (width, height) = size;
        let mut canvas = Canvas::new(size);
        if width < 8 || height < 5 {
            return canvas.frame(None);
        }
        let key = |action| {
            keymap
                .display(action)
                .replace('⌃', "ctrl+")
                .replace("escape", "esc")
        };
        let back = key("workspaces.back");
        let open = key("workspaces.open");
        let delete = key("workspaces.delete");
        let forget = key("workspaces.forget");
        let refresh = key("workspaces.refresh");
        let add = key("workspaces.add_folder");
        let retry = if refresh.is_empty() {
            String::new()
        } else {
            format!("Press {refresh} to retry")
        };
        let right = width - 3;
        let mut at = canvas.text(3, 0, right, "Workspaces", TEXT, true);
        let mut summary = format!(" · {} loaded", self.entries.len());
        if self.cursor.is_some() {
            summary.push_str(" · more available");
        }
        at = canvas.text(at, 0, right, &summary, QUIET, false);
        if self.loading {
            at = canvas.text(at, 0, right, " · ", QUIET, false);
            canvas.text(at, 0, right, SPINNER[tick % SPINNER.len()], QUIET, false);
        }
        canvas.text(
            right.saturating_sub(back.width()),
            0,
            right,
            &back,
            QUIET,
            false,
        );
        canvas.band(1, 1, width - 3, crate::chrome::BAND);
        canvas.text(1, 1, right, "▌", crate::chrome::ACTIVE, false);
        let caret = if self.search.is_empty() {
            canvas.text(
                3,
                1,
                right,
                "Search workspaces or type a folder path",
                QUIET,
                false,
            );
            3
        } else {
            let shown = truncate_left(&self.search, right - 4);
            canvas.text(3, 1, right, &shown, PLAIN, false)
        };
        let details = width >= 120;
        let row_width = if details {
            (width - 7) * 66 / 100
        } else {
            width
        };
        let clip = if details { row_width } else { width };
        let bottom = height - 1;
        current::draw(&mut canvas, size, current, home, &add);
        let top = 3 + current::rows(height);
        let track = self.track.get().update(self.rows(), bottom - top);
        self.track.set(track);
        track.draw(&mut canvas, clip - 1, top, (BORDER, BACKGROUND));
        let clip = clip - usize::from(track.visible());
        let mut row = top;
        canvas.sheet((2, row, clip.saturating_sub(2), bottom - row), ("", TEXT));
        let line = |canvas: &mut Canvas,
                    row: &mut usize,
                    x: usize,
                    spans: &[(&str, crate::style::Color, bool)]| {
            if *row < bottom {
                let mut at = x;
                for (text, color, bold) in spans {
                    let start = at;
                    at = canvas.text(at, *row, clip, text, *color, *bold);
                    if text.is_empty() {
                        at = start + 1;
                    }
                }
            }
            *row += 1;
        };
        if let Some(folder) = self.typed_folder() {
            let label = format!("▌ Open folder {folder} · enter");
            if row < bottom {
                canvas.band(3, row, row_width.min(clip.saturating_sub(3)), SELECTED);
            }
            line(&mut canvas, &mut row, 3, &[(&label, SELECTED_TEXT, true)]);
            line(&mut canvas, &mut row, 3, &[]);
        }
        if !self.loading || !self.entries.is_empty() {
            if self.error && self.entries.is_empty() {
                line(
                    &mut canvas,
                    &mut row,
                    3,
                    &[("Could not load workspaces", ERROR, false)],
                );
                line(&mut canvas, &mut row, 3, &[(&retry, QUIET, false)]);
            } else if self.entries.is_empty() {
                line(
                    &mut canvas,
                    &mut row,
                    3,
                    &[("No workspaces found", INFO, true)],
                );
                line(
                    &mut canvas,
                    &mut row,
                    3,
                    &[("Try another search or refresh the inventory.", QUIET, false)],
                );
            } else {
                let mut previous: Option<(&str, &str)> = None;
                let mut first = true;
                for (index, entry) in self.entries.iter().enumerate() {
                    let key = (entry.project.as_str(), entry.worktree.as_str());
                    if previous != Some(key) {
                        if !first {
                            line(&mut canvas, &mut row, 3, &[]);
                        }
                        first = false;
                        if row < bottom {
                            canvas.band(2, row, clip - 2, crate::chrome::BAND);
                        }
                        let title = entry.title();
                        let mut worktree = format!(" {}", abbreviate(&entry.worktree, home));
                        if !self.owner.is_empty() {
                            worktree = format!("{worktree} · {}", self.owner);
                        }
                        line(
                            &mut canvas,
                            &mut row,
                            6,
                            &[(&title, INFO, true), (&worktree, QUIET, false)],
                        );
                        previous = Some(key);
                    }
                    if row >= bottom {
                        row += 1;
                        continue;
                    }
                    let active = index == self.selected && self.typed_folder().is_none();
                    let destructive = self.armed.as_ref().is_some_and(|(project, directory)| {
                        project == &entry.project && directory == &entry.directory
                    });
                    if destructive || active {
                        canvas.band(3, row, row_width.min(clip - 3), SELECTED);
                        canvas.text(
                            3,
                            row,
                            clip,
                            "▌",
                            if destructive {
                                ERROR
                            } else {
                                crate::chrome::ACTIVE
                            },
                            false,
                        );
                    }
                    let glyph = if entry.directory == current {
                        "●"
                    } else if entry.available {
                        "✓"
                    } else {
                        "○"
                    };
                    let directory = abbreviate(&entry.directory, home);
                    let meta = format!("{} sess {}", entry.sessions, relative(entry.active, now));
                    let path = row_width.saturating_sub(meta.len() + 30).max(4);
                    let location = match entry.branch_label() {
                        Some(branch) if path >= 12 => {
                            let branch_budget = path.saturating_sub(6).min(18);
                            let suffix = format!(" ({})", truncate(&branch, branch_budget));
                            let dir_budget = path.saturating_sub(suffix.width()).max(4);
                            format!("{}{suffix}", truncate_left(&directory, dir_budget))
                        }
                        _ => truncate_left(&directory, path),
                    };
                    let label = if destructive {
                        format!("Press {delete} again to delete copy {directory}")
                    } else {
                        format!("{glyph} {:<8} {:<path$} {meta}", entry.kind(), location)
                    };
                    let fg = if destructive {
                        ERROR
                    } else if active {
                        SELECTED_TEXT
                    } else if entry.available {
                        TEXT
                    } else {
                        QUIET
                    };
                    let limit = (3 + row_width).saturating_sub(1).min(clip);
                    canvas.text(
                        4,
                        row,
                        limit,
                        &truncate(&label, limit - 4),
                        fg,
                        active || destructive,
                    );
                    row += 1;
                    if let Some(running) = entry.running_line() {
                        if row < bottom {
                            canvas.text(6, row, limit, &truncate(&running, limit - 6), INFO, false);
                        }
                        row += 1;
                    }
                }
                if self.loading_more {
                    line(&mut canvas, &mut row, 3, &[("Loading more…", QUIET, false)]);
                }
                if self.error {
                    line(
                        &mut canvas,
                        &mut row,
                        3,
                        &[("Could not load more workspaces", ERROR, false)],
                    );
                    line(&mut canvas, &mut row, 3, &[(&retry, QUIET, false)]);
                }
            }
        }
        if self.loading && self.entries.is_empty() {
            let text = format!("{} Loading workspaces…", SPINNER[tick % SPINNER.len()]);
            line(&mut canvas, &mut row, 3, &[(&text, QUIET, false)]);
        }
        if details {
            self.details(&mut canvas, row_width, width, bottom, now, home);
        }
        let available = width - 6;
        let hint = [
            (&open, "open"),
            (&add, "add folder"),
            (&delete, "delete copy"),
            (&forget, "forget"),
            (&refresh, "refresh"),
            (&back, "back"),
        ]
        .into_iter()
        .filter(|(key, _)| !key.is_empty())
        .fold("↑↓ select".to_owned(), |hint, (key, action)| {
            format!("{hint} · {key} {action}")
        });
        let hint = wrap(&hint, available);
        let first = hint.first().cloned().unwrap_or_default();
        let widest = hint
            .iter()
            .enumerate()
            .map(|(index, line)| line.width() + usize::from(index + 1 < hint.len()))
            .max()
            .unwrap_or(0);
        canvas.text(
            3 + (available.saturating_sub(widest)) / 2,
            height - 1,
            width - 3,
            &first,
            QUIET,
            false,
        );
        let mut frame = canvas.frame(Some((caret as u16, 1)));
        if let Some((project, directory)) = &self.forgetting
            && let Some(entry) = self
                .entries
                .iter()
                .find(|entry| &entry.project == project && &entry.directory == directory)
        {
            crate::confirm::forget_overlay(&mut frame, size, entry.sessions, directory);
        }
        if let Some(dirty) = &self.dirty_copy {
            dirty.confirmation.overlay(&mut frame, size);
        }
        frame
    }

    pub(crate) fn overlay_open(&self) -> bool {
        self.forgetting.is_some() || self.dirty_copy.is_some()
    }

    fn deletable(&self, project: &str, directory: &str, current: &str) -> bool {
        directory != current
            && self.entries.iter().any(|entry| {
                entry.project == project
                    && entry.directory == directory
                    && entry.strategy.is_some()
                    && entry.available
            })
    }

    fn dirty_copy(
        &mut self,
        project: &str,
        directory: &str,
        files: Option<Vec<String>>,
        current: &str,
    ) {
        if !self.deletable(project, directory, current) {
            return;
        }
        let confirmation = copy_delete_confirmation(directory, files);
        self.dirty_copy = Some(DirtyCopy {
            project: project.into(),
            directory: directory.into(),
            confirmation,
        });
    }

    fn rows(&self) -> usize {
        if self.entries.is_empty() {
            return if self.loading { 1 } else { 2 };
        }
        let groups = self
            .entries
            .iter()
            .enumerate()
            .filter(|(index, entry)| {
                *index == 0
                    || self.entries[index - 1].project != entry.project
                    || self.entries[index - 1].worktree != entry.worktree
            })
            .count();
        let running = self
            .entries
            .iter()
            .filter(|entry| entry.running_line().is_some())
            .count();
        2 * groups - 1
            + running
            + self.entries.len()
            + usize::from(self.loading_more)
            + 2 * usize::from(self.error)
    }

    fn details(
        &self,
        canvas: &mut Canvas,
        x: usize,
        width: usize,
        bottom: usize,
        now: u64,
        home: Option<&str>,
    ) {
        let top = 3 + current::rows(bottom + 1);
        canvas.sheet((x + 1, top, width - x - 3, bottom - top), ("", TEXT));
        let left = x + 3;
        let right = width - 3;
        let mut row = top;
        let Some(entry) = self.entries.get(self.selected) else {
            canvas.text(left, row, right, "Select a workspace", QUIET, false);
            return;
        };
        let (status, ink) = if entry.available {
            ("Available", crate::projects::SUCCESS)
        } else {
            ("Folder not found on this computer", ERROR)
        };
        canvas.text(left, row, right, status, ink, true);
        row += 2;
        let value_x = left + 17;
        let mut fields = vec![("Directory", abbreviate(&entry.directory, home))];
        if let Some(branch) = entry.branch_label() {
            fields.push(("Branch", branch));
        }
        fields.extend([
            ("Project", entry.title()),
            ("Kind", entry.kind().into()),
            ("Sessions", entry.sessions.to_string()),
            ("Last activity", relative(entry.active, now)),
        ]);
        for (label, value) in fields {
            if row >= bottom {
                return;
            }
            canvas.text(left, row, value_x, label, QUIET, false);
            let lines = if value.is_empty() {
                vec![String::new()]
            } else {
                wrap(&value, right.saturating_sub(value_x))
            };
            for text in lines {
                if row < bottom {
                    canvas.text(value_x, row, right, &text, PLAIN, false);
                }
                row += 1;
            }
        }
        row += 1;
        if row < bottom {
            canvas.band(x + 1, row - 1, width - x - 3, BACKGROUND);
            canvas.text(left, row, right, "Recent sessions", INFO, true);
        }
        row += 2;
        let lines: Vec<String> = match &self.recent {
            Some(recent) if recent.directory == entry.directory && !recent.loading => {
                if recent.sessions.is_empty() {
                    vec!["No recent sessions".into()]
                } else {
                    recent.sessions.iter().take(3).cloned().collect()
                }
            }
            _ => vec!["Loading sessions…".into()],
        };
        for text in lines {
            if row < bottom {
                canvas.text(
                    left,
                    row,
                    right,
                    &truncate(&text, right - left),
                    QUIET,
                    false,
                );
            }
            row += 1;
        }
        row += 1;
        if entry.working.is_empty() || row >= bottom {
            return;
        }
        canvas.text(left, row, right, "Sessions and agents", INFO, true);
        row += 2;
        for (running, label) in &entry.working {
            if row >= bottom {
                return;
            }
            let mark = if *running { "●" } else { "○" };
            canvas.text(
                left,
                row,
                right,
                &truncate(&format!("{mark} {label}"), right - left),
                if *running { TEXT } else { QUIET },
                false,
            );
            row += 1;
        }
    }
}

pub(crate) async fn page(
    client: &Client,
    page: &Page,
) -> Result<(Vec<Entry>, Option<String>), String> {
    let mut query = json!({"limit":50});
    if !page.search.is_empty() {
        query["search"] = json!(page.search);
    }
    if let Some(cursor) = &page.cursor {
        query["cursor"] = json!(cursor);
    }
    let result = read(
        client,
        "project.inventory",
        Scope::Machine,
        json!({"query":query}),
    )
    .await?;
    let mut items: Vec<Entry> = result["data"]["data"]
        .as_array()
        .ok_or_else(|| "Invalid workspace inventory".to_owned())?
        .iter()
        .filter_map(Entry::parse)
        .collect();
    let sessions = read(
        client,
        "session.list",
        Scope::Machine,
        json!({"query":{"limit":200,"order":"desc"}}),
    )
    .await;
    let active = read(client, "session.active", Scope::Machine, json!({})).await;
    if let (Ok(sessions), Ok(active)) = (sessions, active)
        && let Some(sessions) = sessions["data"]["data"].as_array()
    {
        attach_working(&mut items, sessions, &active["data"]);
    }
    Ok((
        items,
        wire::field(&result["data"]["cursor"], "next").map(str::to_owned),
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Write {
    DeleteCopy,
    ForceDeleteCopy,
    Forget,
}

#[derive(Debug)]
pub(crate) enum WriteError {
    Failed(String),
    Dirty(Option<Vec<String>>),
}

impl From<String> for WriteError {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}

impl From<&str> for WriteError {
    fn from(error: &str) -> Self {
        Self::Failed(error.into())
    }
}

pub(crate) fn copy_delete_confirmation(
    directory: &str,
    files: Option<Vec<String>>,
) -> crate::confirm::Confirm {
    let target = truncate(&crate::terminal::safe(directory), 52);
    let mut message = format!("This working copy has file changes. Delete {target} anyway?");
    if let Some(files) = files.filter(|files| !files.is_empty()) {
        for file in files.iter().take(8) {
            message.push_str(" • ");
            message.push_str(file);
        }
        if files.len() > 8 {
            message.push_str(&format!(" • {} more", files.len() - 8));
        }
    } else {
        message.push_str(" File details unavailable.");
    }
    let mut confirmation = crate::confirm::Confirm::new("Delete working copy?", "Delete", message);
    confirmation.confirm = false;
    confirmation
}

fn force_required(error: &ycoding_client::Error) -> bool {
    match error {
        ycoding_client::Error::Server { type_name, payload }
            if type_name == "ycoding.v5.ProjectCopyError" =>
        {
            wire::decode(payload.clone()).is_ok_and(|value| value["data"]["forceRequired"] == true)
        }
        _ => false,
    }
}

async fn changed_files(client: &Client, directory: &str) -> Option<Vec<String>> {
    let location = ycoding_client::Location {
        directory: directory.into(),
        workspace_id: None,
    };
    let response = wire::read(
        client,
        "vcs.status",
        Scope::Location(location),
        json!({"query":{"location":{"directory":directory}}}),
    )
    .await
    .ok()?;
    if response["location"]["directory"] != directory
        || !response["location"]["workspaceID"].is_null()
    {
        return None;
    }
    Some(
        response["data"]
            .as_array()?
            .iter()
            .filter_map(|file| {
                let path = crate::terminal::safe(wire::field(file, "file")?);
                let status = match wire::field(file, "status")? {
                    "added" => "A",
                    "deleted" => "D",
                    _ => "M",
                };
                Some(format!(
                    "{status} {} +{} -{}",
                    truncate(&path, 52),
                    file["additions"].as_u64()?,
                    file["deletions"].as_u64()?
                ))
            })
            .collect(),
    )
}

pub(crate) async fn write(
    client: &Client,
    write: Write,
    project: &str,
    directory: &str,
    location: &ycoding_client::Location,
) -> Result<(), WriteError> {
    match write {
        Write::DeleteCopy | Write::ForceDeleteCopy => {
            let mut query = json!({"directory":location.directory});
            if let Some(workspace) = &location.workspace_id {
                query["workspace"] = json!(workspace);
            }
            let force = write == Write::ForceDeleteCopy;
            let request = json!({"params":{"projectID":project},"query":{"location":query},"payload":{"directory":directory,"force":force}});
            let result = compio::time::timeout(
                wire::READ_TIMEOUT,
                client.call(
                    "projectCopy.remove",
                    Scope::Location(location.clone()),
                    wire::encode(request),
                ),
            )
            .await
            .map_err(|_| WriteError::Failed("Working copy removal was not confirmed".into()))?;
            match result {
                Ok(_) => {}
                Err(error) if !force && force_required(&error) => {
                    return Err(WriteError::Dirty(changed_files(client, directory).await));
                }
                Err(_) => {
                    return Err(WriteError::Failed(
                        "Working copy removal was not confirmed".into(),
                    ));
                }
            }
        }
        Write::Forget => {
            read(
                client,
                "project.forget",
                Scope::Machine,
                json!({"params":{"projectID":project},"payload":{"directory":directory}}),
            )
            .await?;
        }
    }
    Ok(())
}

pub(crate) fn unavailable(app: &mut crate::session::App, directory: &str) {
    crate::actions::toast(
        app,
        crate::actions::Variant::Warning,
        None,
        format!("Directory is unavailable: {directory}"),
        5000,
    );
}

pub(crate) fn settle(
    app: &mut crate::session::App,
    write: Write,
    (project, directory): (&str, &str),
    result: Result<(), WriteError>,
) {
    use crate::actions::{Variant, toast};
    let mut pending = false;
    if let crate::session::Modal::Workspaces(state) = &mut app.modal
        && state.pending_delete.as_ref().is_some_and(
            |(expected_project, expected_directory, expected_write)| {
                expected_project == project
                    && expected_directory == directory
                    && *expected_write == write
            },
        )
    {
        pending = true;
        state.pending_delete = None;
    }
    match (write, result) {
        (_, Ok(())) => {
            if let crate::session::Modal::Workspaces(state) = &mut app.modal {
                state.remove(project, directory);
            }
            if write == Write::Forget {
                toast(
                    app,
                    Variant::Success,
                    None,
                    "Workspace directory forgotten",
                    5000,
                );
            }
        }
        (Write::DeleteCopy | Write::ForceDeleteCopy, Err(WriteError::Failed(error))) => toast(
            app,
            Variant::Error,
            Some("Failed to delete project copy"),
            error,
            5000,
        ),
        (Write::DeleteCopy, Err(WriteError::Dirty(files))) if pending => {
            if let crate::session::Modal::Workspaces(state) = &mut app.modal {
                state.dirty_copy(project, directory, files, &app.location.directory);
            }
        }
        (_, Err(WriteError::Dirty(_))) => {}
        (Write::Forget, Err(_)) => toast(
            app,
            Variant::Error,
            None,
            "Failed to forget workspace directory",
            5000,
        ),
    }
}

/// Lists each root's Sessions and agents from the Session list, running ones first.
fn attach_working(entries: &mut [Entry], sessions: &[Value], active: &Value) {
    for entry in entries {
        let mut rows = sessions
            .iter()
            .filter(|session| session["origin"] != "dots-unattributed")
            .filter(|session| session["location"]["directory"] == entry.directory.as_str())
            .map(|session| {
                let running = wire::field(session, "id").is_some_and(|id| active.get(id).is_some());
                let kind = if session["parentID"].is_string() {
                    "agent"
                } else {
                    "session"
                };
                let agent = wire::field(session, "agent").unwrap_or("default");
                let title = wire::field(session, "title").unwrap_or("untitled");
                (
                    running,
                    crate::terminal::safe(&format!("{kind} {agent} · {title}")),
                )
            })
            .collect::<Vec<_>>();
        rows.sort_by_key(|(running, _)| !running);
        entry.working = rows;
    }
}

pub(crate) async fn recent(client: &Client, directory: &str) -> Result<Vec<String>, String> {
    let query = json!({"directory":directory,"limit":3,"order":"desc","parentID":null,"background":"exclude"});
    let result = read(
        client,
        "session.list",
        Scope::Machine,
        json!({"query":query}),
    )
    .await?;
    Ok(recent_titles(
        result["data"]["data"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default(),
    ))
}

fn recent_titles(sessions: &[Value]) -> Vec<String> {
    sessions
        .iter()
        .filter(|session| session["origin"] != "dots-unattributed")
        .map(|session| {
            let title = session["title"].as_str().unwrap_or_default();
            if session["origin"] == "dots-executor" {
                if title.is_empty() {
                    "Dots".into()
                } else {
                    format!("{title} · Dots")
                }
            } else {
                title.to_owned()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{compare, encode, fixture};

    const NOW: u64 = 1_000 * 24 * 60 * 60_000;
    const MINUTE: u64 = 60_000;

    fn inventory() -> Vec<Entry> {
        inventory_at(NOW)
    }

    fn inventory_at(now: u64) -> Vec<Entry> {
        [
            json!({"projectID":"global","projectWorktree":"/","directory":"/tmp/scratch","sessions":1,"timeActive":now - 5 * MINUTE,"available":true}),
            json!({"projectID":"proj_app","projectName":"app","projectWorktree":"/srv/app","directory":"/srv/app","sessions":4,"timeActive":now - 3 * MINUTE,"available":true}),
            json!({"projectID":"proj_app","projectName":"app","projectWorktree":"/srv/app","directory":"/srv/copies/app-feature","strategy":"git_worktree","sessions":1,"timeActive":now - 130 * MINUTE,"available":true}),
            json!({"projectID":"proj_app","projectName":"app","projectWorktree":"/srv/app","directory":"/srv/app/packages/core","sessions":2,"timeActive":now - 30 * 60 * MINUTE,"available":true}),
            json!({"projectID":"proj_app","projectName":"app","projectWorktree":"/srv/app","directory":"/srv/elsewhere/app-old-checkout-with-a-really-long-directory-name","sessions":12,"timeActive":now - 9 * 24 * 60 * MINUTE,"available":false}),
            json!({"projectID":"proj_docs","projectWorktree":"/srv/docs","directory":"/srv/docs","sessions":0,"timeActive":now - 59 * MINUTE,"available":true}),
        ]
        .iter()
        .filter_map(Entry::parse)
        .collect()
    }

    fn recent_for(directory: &str) -> Vec<String> {
        if directory == "/tmp/scratch" {
            vec!["Fix flaky test".into(), "Investigate memory".into()]
        } else {
            Vec::new()
        }
    }

    fn run(width: usize, result: Option<Result<Vec<Entry>, String>>, keys: &[Key]) -> Workspaces {
        let (mut state, load) = Workspaces::new();
        let mut pending = vec![load];
        let respond = |state: &mut Workspaces, pending: &mut Vec<Load>| {
            while let Some(load) = pending.pop() {
                if let Some((generation, directory)) = load.recent {
                    let sessions = recent_for(&directory);
                    state.apply_recent(generation, directory, Ok(sessions));
                }
                if let (Some(page), Some(result)) = (load.page, result.clone()) {
                    let filtered = result.map(|items| {
                        let items = items
                            .into_iter()
                            .filter(|entry| {
                                page.search.is_empty() || entry.directory.contains(&page.search)
                            })
                            .collect::<Vec<_>>();
                        (items, None)
                    });
                    if let Some((generation, directory)) = state.apply_page(
                        page.generation,
                        page.cursor.is_some(),
                        filtered,
                        width >= 120,
                    ) {
                        pending.push(Load {
                            page: None,
                            recent: Some((generation, directory)),
                        });
                    }
                }
            }
        };
        respond(&mut state, &mut pending);
        for key in keys {
            if let Outcome::Load(load) = state.key(key, width, "/tmp/ycoding/palette-keyboard") {
                pending.push(load);
                respond(&mut state, &mut pending);
            }
        }
        state
    }

    #[test]
    fn workspace_overview_pairs_search_with_availability_and_recent_sessions() {
        let frame = run(140, Some(Ok(inventory())), &[]).render((140, 40), NOW, "", None);
        let text = frame
            .lines
            .iter()
            .map(|row| row.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("Search workspaces")
                && text.contains("Available")
                && text.contains("Recent sessions"),
            "{text}"
        );
        assert!(text.contains("▌") && !text.contains('┃'));
    }

    #[test]
    fn workspaces_cells_match_the_bun_oracle() {
        let ready = || Some(Ok(inventory()));
        let typed = "app".chars().map(Key::Char).collect::<Vec<_>>();
        let mut bottom = vec![Key::Down; 7];
        bottom.push(Key::Up);
        let cases: Vec<(&str, (usize, usize), Workspaces, u64)> = vec![
            (
                "workspaces-list-80x24",
                (80, 24),
                run(80, ready(), &[]),
                NOW,
            ),
            (
                "workspaces-list-110x30",
                (110, 30),
                run(110, ready(), &[]),
                NOW,
            ),
            (
                "workspaces-list-140x40",
                (140, 40),
                run(140, ready(), &[]),
                NOW,
            ),
            (
                "workspaces-down-110x30",
                (110, 30),
                run(110, ready(), &[Key::Down, Key::Down]),
                NOW,
            ),
            (
                "workspaces-bottom-140x40",
                (140, 40),
                run(140, ready(), &bottom),
                NOW,
            ),
            (
                "workspaces-search-110x30",
                (110, 30),
                run(110, ready(), &typed),
                NOW,
            ),
            (
                "workspaces-loading-110x30",
                (110, 30),
                run(110, None, &[]),
                0,
            ),
            (
                "workspaces-error-110x30",
                (110, 30),
                run(110, Some(Err("offline".into())), &[]),
                NOW,
            ),
            (
                "workspaces-empty-110x30",
                (110, 30),
                run(110, Some(Ok(Vec::new())), &[]),
                NOW,
            ),
        ];
        let failures = cases
            .into_iter()
            .filter_map(|(name, size, state, now)| {
                let frame = state.render(size, now, "/tmp/ycoding/palette-keyboard", Some("/root"));
                compare(
                    name,
                    &fixture(&format!("{name}.panel")),
                    &encode(&frame, (0, 0, size.0, size.1)),
                )
            })
            .collect::<Vec<_>>();
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn workspace_lists_scroll_like_the_bun_oracle() {
        let many = || {
            Some(Ok((1..=30u64)
                .filter_map(|index| {
                    Entry::parse(&json!({
                        "projectID":"proj_app","projectName":"app","projectWorktree":"/srv/app",
                        "directory":format!("/srv/app/packages/pkg-{index:02}"),"sessions":index - 1,
                        "timeActive":NOW - (index - 1) * 7 * MINUTE,"available":true
                    }))
                })
                .collect::<Vec<_>>()))
        };
        let mut up = vec![Key::Down; 29];
        up.extend(vec![Key::Up; 27]);
        let failures = [
            (
                "workspaces-many-110x30",
                run(110, many(), &vec![Key::Down; 25]),
            ),
            ("workspaces-many-up-110x30", run(110, many(), &up)),
        ]
        .into_iter()
        .filter_map(|(name, state)| {
            let frame = state.render(
                (110, 30),
                NOW,
                "/tmp/ycoding/palette-keyboard",
                Some("/root"),
            );
            compare(
                name,
                &fixture(&format!("{name}.panel")),
                &encode(&frame, (0, 0, 110, 30)),
            )
        })
        .collect::<Vec<_>>();
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn workspace_outcomes_show_bun_toasts() {
        let open = |keys: &[Key]| {
            let mut app = crate::session::App::new(
                ycoding_client::Location {
                    directory: "/tmp/ycoding/palette-keyboard".into(),
                    workspace_id: None,
                },
                crate::launch::Selection::Home,
            );
            let mut state = run(
                110,
                Some(Ok(inventory_at(crate::session::epoch_millis()))),
                keys,
            );
            state.forgetting = None;
            app.modal = crate::session::Modal::Workspaces(Box::new(state));
            app
        };
        let mut missing = open(&vec![Key::Down; 4]);
        let crate::session::Modal::Workspaces(state) = &mut missing.modal else {
            unreachable!()
        };
        let Outcome::Unavailable(directory) = state.key(&Key::Enter, 110, "") else {
            panic!("the checkout is unavailable");
        };
        unavailable(&mut missing, &directory);
        let mut forgotten = open(&[Key::Down]);
        settle(
            &mut forgotten,
            Write::Forget,
            ("proj_app", "/srv/app"),
            Ok(()),
        );
        let mut forget_failed = open(&[Key::Down]);
        settle(
            &mut forget_failed,
            Write::Forget,
            ("proj_app", "/srv/app"),
            Err("Copy is busy".into()),
        );
        let mut delete_failed = open(&[Key::Down, Key::Down]);
        settle(
            &mut delete_failed,
            Write::DeleteCopy,
            ("proj_app", "/srv/copies/app-feature"),
            Err("UnexpectedStatus".into()),
        );
        let failures = [
            ("workspaces-unavailable-110x30", missing),
            ("workspaces-forgotten-110x30", forgotten),
            ("workspaces-forget-failed-110x30", forget_failed),
            ("workspaces-delete-failed-110x30", delete_failed),
        ]
        .into_iter()
        .filter_map(|(name, app)| {
            compare(
                name,
                &fixture(&format!("{name}.panel")),
                &encode(&crate::view::frame(&app, (110, 30)), (0, 0, 110, 30)),
            )
        })
        .collect::<Vec<_>>();
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn workspaces_keys_open_available_directories_only() {
        let mut state = run(110, Some(Ok(inventory())), &[Key::Down]);
        assert!(
            matches!(state.key(&Key::Enter, 110, ""), Outcome::Open(directory) if directory == "/srv/app")
        );
        for _ in 0..3 {
            state.key(&Key::Down, 110, "");
        }
        assert!(matches!(
            state.key(&Key::Enter, 110, ""),
            Outcome::Unavailable(_)
        ));
        assert!(matches!(state.key(&Key::Escape, 110, ""), Outcome::Back));
        assert!(matches!(
            state.key(&Key::Ctrl('r'), 110, ""),
            Outcome::Load(Load { page: Some(_), .. })
        ));
        assert!(state.entries.is_empty() && state.loading);
    }

    #[test]
    fn workspaces_dirty_copy_requires_separate_confirmation_after_typed_rejection() {
        let typed = |name: &str, force_required: bool| ycoding_client::Error::Server {
            type_name: name.into(),
            payload: wire::encode(json!({"name":"ProjectCopyError","data":{
                "message":"Dirty working copy","forceRequired":force_required
            }})),
        };
        assert!(force_required(&typed("ycoding.v5.ProjectCopyError", true)));
        assert!(!force_required(&typed(
            "ycoding.v5.ProjectCopyError",
            false
        )));
        assert!(!force_required(&typed("ycoding.v5.UnknownError", true)));

        let project = "proj_app";
        let directory = "/srv/copies/app-feature";
        let mut app = crate::session::App::new(
            ycoding_client::Location {
                directory: "/srv/app".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Home,
        );
        let state = run(110, Some(Ok(inventory())), &[Key::Down, Key::Down]);
        app.modal = crate::session::Modal::Workspaces(Box::new(state));
        let attempt = |app: &mut crate::session::App| {
            let crate::session::Modal::Workspaces(state) = &mut app.modal else {
                panic!()
            };
            assert!(matches!(
                state.key(&Key::Ctrl('d'), 110, "/srv/app"),
                Outcome::None
            ));
            assert!(matches!(state.key(&Key::Ctrl('d'), 110, "/srv/app"),
                Outcome::DeleteCopy(owner, path) if owner == project && path == directory));
            settle(
                app,
                Write::DeleteCopy,
                (project, directory),
                Err(WriteError::Dirty(Some(vec!["M notes.txt +2 -1".into()]))),
            );
        };
        attempt(&mut app);
        let crate::session::Modal::Workspaces(state) = &mut app.modal else {
            panic!()
        };
        let frame = state.render((80, 24), 0, "/srv/app", None);
        assert!(
            frame
                .lines
                .iter()
                .any(|line| line.text.contains("Delete working copy?"))
        );
        assert!(
            frame
                .lines
                .iter()
                .any(|line| line.text.contains("notes.txt"))
        );
        assert!(matches!(
            state.key(&Key::Left, 80, "/srv/app"),
            Outcome::None
        ));
        assert!(matches!(
            state.key(&Key::Enter, 80, "/srv/app"),
            Outcome::None
        ));
        assert!(state.dirty_copy.is_none());

        attempt(&mut app);
        let crate::session::Modal::Workspaces(state) = &mut app.modal else {
            panic!()
        };
        assert!(matches!(
            state.key(&Key::Right, 80, "/srv/app"),
            Outcome::None
        ));
        assert!(matches!(state.key(&Key::Enter, 80, "/srv/app"),
            Outcome::ForceDeleteCopy(owner, path) if owner == project && path == directory));
        assert_eq!(
            state.pending_delete.as_ref().map(|(_, _, write)| *write),
            Some(Write::ForceDeleteCopy)
        );
        settle(
            &mut app,
            Write::ForceDeleteCopy,
            (project, directory),
            Err(WriteError::Failed("Refused".into())),
        );
        let crate::session::Modal::Workspaces(state) = &app.modal else {
            panic!()
        };
        assert!(state.dirty_copy.is_none());
        assert!(state.pending_delete.is_none());
        assert!(
            state
                .entries
                .iter()
                .any(|entry| entry.directory == directory)
        );
    }

    #[test]
    fn workspaces_write_keys_confirm_before_sending() {
        let mut state = run(110, Some(Ok(inventory())), &[Key::Down, Key::Down]);
        assert!(matches!(state.key(&Key::Ctrl('d'), 110, ""), Outcome::None));
        assert!(matches!(
            state.key(&Key::Ctrl('d'), 110, ""),
            Outcome::DeleteCopy(project, directory) if project == "proj_app" && directory == "/srv/copies/app-feature"
        ));
        state.key(&Key::Up, 110, "");
        assert!(matches!(state.key(&Key::Ctrl('d'), 110, ""), Outcome::None));
        assert!(state.armed.is_none());
        assert!(matches!(
            state.key(&Key::Ctrl('x'), 110, "/srv/app"),
            Outcome::None
        ));
        assert!(state.forgetting.is_none());
        state.key(&Key::Ctrl('x'), 110, "");
        assert!(matches!(state.key(&Key::Escape, 110, ""), Outcome::None));
        assert!(state.forgetting.is_none());
        state.key(&Key::Ctrl('x'), 110, "");
        assert!(matches!(
            state.key(&Key::Enter, 110, ""),
            Outcome::Forget(project, directory) if project == "proj_app" && directory == "/srv/app"
        ));
        state.remove("proj_app", "/srv/app");
        assert_eq!(state.entries.len(), 5);
    }

    #[test]
    fn workspaces_ignore_stale_pages() {
        let (mut state, _) = Workspaces::new();
        let Outcome::Load(Load {
            page: Some(page), ..
        }) = state.key(&Key::Char('a'), 80, "")
        else {
            panic!("typing reloads");
        };
        state.apply_page(page.generation - 1, false, Ok((inventory(), None)), false);
        assert!(state.entries.is_empty() && state.loading);
        state.apply_page(page.generation, false, Ok((inventory(), None)), false);
        assert_eq!(state.entries.len(), 6);
    }

    #[test]
    fn each_root_names_the_sessions_and_agents_working_in_it() {
        let mut entries = inventory();
        let sessions = [
            json!({"id":"ses_idle","agent":"god","title":"Old plan","location":{"directory":"/srv/app"}}),
            json!({"id":"ses_child","parentID":"ses_root","agent":"explore","title":"Map callers","location":{"directory":"/srv/app"}}),
            json!({"id":"ses_other","agent":"god","title":"Elsewhere","location":{"directory":"/srv/docs"}}),
        ];
        attach_working(
            &mut entries,
            &sessions,
            &json!({"ses_child":{"type":"running"}}),
        );
        let app = entries
            .iter()
            .find(|entry| entry.directory == "/srv/app")
            .unwrap();
        assert_eq!(
            app.working,
            [
                (true, "agent explore · Map callers".to_owned()),
                (false, "session god · Old plan".to_owned()),
            ]
        );
        let frame = run(140, Some(Ok(entries)), &[]).render((140, 40), NOW, "", None);
        let text = frame
            .lines
            .iter()
            .map(|row| row.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("● agent explore · Map callers"), "{text}");
        assert!(!text.contains("● session god"), "{text}");
    }

    #[test]
    fn ctrl_n_starts_a_typed_folder_and_enter_opens_it() {
        let (mut state, _) = Workspaces::new();
        state.key(&Key::Ctrl('n'), 80, "");
        for value in "code".chars() {
            state.key(&Key::Char(value), 80, "");
        }
        assert!(
            matches!(state.key(&Key::Enter, 80, ""), Outcome::Choose(path) if path == "~/code")
        );
    }

    #[test]
    fn recent_sessions_badge_dots_executor_and_exclude_dots_unattributed() {
        let sessions = [
            json!({"id": "ses_dots", "title": "Fix CI", "origin": "dots-executor"}),
            json!({"id": "ses_unattributed", "title": "Background noise", "origin": "dots-unattributed"}),
            json!({"id": "ses_plain", "title": "Dots · unattributed"}),
        ];
        assert_eq!(
            recent_titles(&sessions),
            vec!["Fix CI · Dots", "Dots · unattributed"]
        );
    }

    #[test]
    fn branch_renders_safely_alongside_directory_and_omits_when_absent() {
        let with_branch = Entry::parse(&json!({
            "projectID": "proj_app",
            "projectName": "app",
            "projectWorktree": "/srv/app",
            "directory": "/srv/app",
            "branch": "feat/inv\u{202e}\nctl",
            "sessions": 4,
            "timeActive": NOW - 3 * MINUTE,
            "available": true,
        }))
        .unwrap();
        assert_eq!(with_branch.branch.as_deref(), Some("feat/inv\u{202e}\nctl"));

        for empty in [
            json!({"projectID": "proj_app", "projectWorktree": "/srv/app", "directory": "/srv/copies/app-feature", "sessions": 1, "timeActive": NOW, "available": true}),
            json!({"projectID": "proj_app", "projectWorktree": "/srv/app", "directory": "/srv/app", "branch": null, "sessions": 1, "timeActive": NOW, "available": true}),
            json!({"projectID": "proj_app", "projectWorktree": "/srv/app", "directory": "/srv/app", "branch": "", "sessions": 1, "timeActive": NOW, "available": true}),
            json!({"projectID": "proj_app", "projectWorktree": "/srv/app", "directory": "/srv/app", "branch": "   ", "sessions": 1, "timeActive": NOW, "available": true}),
            json!({"projectID": "proj_app", "projectWorktree": "/srv/app", "directory": "/srv/app", "branch": 42, "sessions": 1, "timeActive": NOW, "available": true}),
        ] {
            assert_eq!(Entry::parse(&empty).unwrap().branch, None);
        }

        let wide_text = |frame: Frame| {
            frame
                .lines
                .iter()
                .map(|row| row.text.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        };

        let wide_branch = wide_text(run(140, Some(Ok(vec![with_branch.clone()])), &[]).render(
            (140, 40),
            NOW,
            "",
            None,
        ));
        assert!(wide_branch.contains("Branch"), "{wide_branch}");
        assert!(
            wide_branch.contains("feat/inv\\u{202e} ctl"),
            "{wide_branch}"
        );
        assert!(wide_branch.contains("/srv/app (feat/inv"), "{wide_branch}");
        assert!(!wide_branch.contains('\u{202e}'), "{wide_branch}");

        let narrow_branch =
            wide_text(run(80, Some(Ok(vec![with_branch])), &[]).render((80, 24), NOW, "", None));
        assert!(
            narrow_branch.contains("/srv/app (feat/inv"),
            "{narrow_branch}"
        );
        assert!(
            narrow_branch.contains("4 sess 3 min ago"),
            "{narrow_branch}"
        );
        assert!(!narrow_branch.contains('\u{202e}'), "{narrow_branch}");

        let without_branch = Entry::parse(&json!({
            "projectID": "proj_app",
            "projectName": "app",
            "projectWorktree": "/srv/app",
            "directory": "/srv/copies/app-feature",
            "strategy": "git_worktree",
            "sessions": 1,
            "timeActive": NOW - 3 * MINUTE,
            "available": true,
        }))
        .unwrap();
        let wide_absent = wide_text(
            run(140, Some(Ok(vec![without_branch.clone()])), &[]).render((140, 40), NOW, "", None),
        );
        assert!(!wide_absent.contains("Branch"), "{wide_absent}");
        assert!(!wide_absent.contains("()"), "{wide_absent}");

        let narrow_absent =
            wide_text(run(80, Some(Ok(vec![without_branch])), &[]).render((80, 24), NOW, "", None));
        assert!(!narrow_absent.contains("()"), "{narrow_absent}");
        assert!(
            narrow_absent.contains("/srv/copies/app-feature"),
            "{narrow_absent}"
        );
    }

    #[test]
    fn workspaces_toasts_yield_to_confirmation_overlays_and_popup_modals() {
        let render = |app: &crate::session::App| {
            crate::view::frame(app, (110, 30))
                .lines
                .iter()
                .map(|row| row.text.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let mut app = crate::session::App::new(
            ycoding_client::Location {
                directory: "/srv/app".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Home,
        );
        let state = run(110, Some(Ok(inventory())), &[Key::Down, Key::Down]);
        app.modal = crate::session::Modal::Workspaces(Box::new(state));

        settle(
            &mut app,
            Write::DeleteCopy,
            ("proj_app", "/srv/copies/app-feature"),
            Err("UnexpectedStatus".into()),
        );
        let page = render(&app);
        assert!(
            page.contains("Failed to delete project copy") && page.contains("UnexpectedStatus"),
            "Workspaces page must display its action toast:\n{page}"
        );

        let crate::session::Modal::Workspaces(state) = &mut app.modal else {
            unreachable!()
        };
        assert!(matches!(
            state.key(&Key::Ctrl('x'), 110, "/srv/app"),
            Outcome::None
        ));
        let with_forget = render(&app);
        assert!(
            with_forget.contains("Forget workspace directory?"),
            "forget confirmation overlay must render:\n{with_forget}"
        );
        assert!(
            !with_forget.contains("Failed to delete project copy")
                && !with_forget.contains("UnexpectedStatus"),
            "toast must not overpaint Workspaces forget confirmation overlay:\n{with_forget}"
        );
        assert!(
            app.actions.toast.is_some(),
            "toast must remain preserved while forget confirmation overlay is open"
        );

        let crate::session::Modal::Workspaces(state) = &mut app.modal else {
            unreachable!()
        };
        assert!(matches!(
            state.key(&Key::Escape, 110, "/srv/app"),
            Outcome::None
        ));
        let after_forget = render(&app);
        assert!(
            after_forget.contains("Failed to delete project copy")
                && after_forget.contains("UnexpectedStatus"),
            "preserved toast must reappear after closing forget confirmation overlay:\n{after_forget}"
        );

        let crate::session::Modal::Workspaces(state) = &mut app.modal else {
            unreachable!()
        };
        assert!(matches!(
            state.key(&Key::Ctrl('d'), 110, "/srv/app"),
            Outcome::None
        ));
        assert!(matches!(
            state.key(&Key::Ctrl('d'), 110, "/srv/app"),
            Outcome::DeleteCopy(owner, path)
                if owner == "proj_app" && path == "/srv/copies/app-feature"
        ));
        settle(
            &mut app,
            Write::DeleteCopy,
            ("proj_app", "/srv/copies/app-feature"),
            Err(WriteError::Dirty(Some(vec!["M notes.txt +2 -1".into()]))),
        );
        unavailable(&mut app, "/srv/elsewhere/missing");
        let with_dirty = render(&app);
        assert!(
            with_dirty.contains("Delete working copy?"),
            "dirty copy confirmation overlay must render:\n{with_dirty}"
        );
        assert!(
            !with_dirty.contains("Directory is unavailable"),
            "toast must not overpaint Workspaces dirty copy confirmation overlay:\n{with_dirty}"
        );
        assert!(
            app.actions.toast.is_some(),
            "toast must remain preserved while dirty copy confirmation overlay is open"
        );

        let crate::session::Modal::Workspaces(state) = &mut app.modal else {
            unreachable!()
        };
        assert!(matches!(
            state.key(&Key::Left, 110, "/srv/app"),
            Outcome::None
        ));
        assert!(matches!(
            state.key(&Key::Enter, 110, "/srv/app"),
            Outcome::None
        ));
        let after_dirty = render(&app);
        assert!(
            after_dirty.contains("Directory is unavailable: /srv/elsewhere/missing"),
            "preserved toast must reappear after cancelling dirty copy confirmation:\n{after_dirty}"
        );

        app.modal = crate::session::Modal::Commands(crate::dialog::Select::default());
        let with_commands = render(&app);
        assert!(
            !with_commands.contains("Directory is unavailable"),
            "popup Commands modal must keep suppressing toasts:\n{with_commands}"
        );

        app.modal = crate::session::Modal::Mcp(Box::default());
        let with_mcp = render(&app);
        assert!(
            with_mcp.contains("Directory is unavailable"),
            "MCP management page must display action toasts:\n{with_mcp}"
        );

        for dialog in [
            crate::services::Dialog::Settings {
                list: Default::default(),
                values: json!({}),
            },
            crate::services::Dialog::Status(Default::default()),
            crate::services::Dialog::Debug {
                list: Default::default(),
                date: "2026-01-02T03:04:05.678Z".into(),
                copied: false,
            },
        ] {
            app.modal = crate::session::Modal::Service(Box::new(dialog));
            let with_service = render(&app);
            assert!(
                with_service.contains("Directory is unavailable"),
                "Settings/System/Debug management page must display action toasts:\n{with_service}"
            );
        }

        app.modal = crate::session::Modal::Projects(Box::default());
        let with_projects = render(&app);
        assert!(
            !with_projects.contains("Directory is unavailable"),
            "non-toast Projects page must remain protected:\n{with_projects}"
        );
    }

    #[test]
    fn a_typed_folder_path_opens_that_folder_until_the_list_is_entered() {
        let mut state = run(110, Some(Ok(inventory())), &[]);
        state.key(&Key::Paste("/srv/new-project".into()), 110, "");
        assert!(
            matches!(state.key(&Key::Enter, 110, ""), Outcome::Choose(path) if path == "/srv/new-project")
        );
        state.entries = inventory();
        state.key(&Key::Down, 110, "");
        assert!(matches!(state.key(&Key::Enter, 110, ""), Outcome::Open(_)));
        state.key(&Key::Up, 110, "");
        assert!(matches!(
            state.key(&Key::Enter, 110, ""),
            Outcome::Choose(_)
        ));
    }
}
