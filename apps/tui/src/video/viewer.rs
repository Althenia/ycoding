use super::{Delivery, Intent, Job, Owner, active, current_job, inventory};
use crate::{
    chrome,
    dialog::style,
    files,
    graphics::{self, Picture, Slice},
    session::App,
    style::Color,
    terminal::{self, Frame, Key, Line},
};
use std::{
    fmt, fs,
    ops::Range,
    path::{Path, PathBuf},
};

const OPEN: &str = "dialog.video.open";
const SAVE: &str = "dialog.video.save";
const ATTACH: &str = "dialog.video.attach";
const EDIT: &str = "dialog.video.edit";
const EXTEND: &str = "dialog.video.extend";
const SAVE_AS: &str = "dialog.video.save_as";
const CANCEL: &str = "dialog.video.cancel";
const RESUME: &str = "dialog.video.resume";
const RETRY: &str = "dialog.video.retry";

struct Playback(PathBuf, fs::Metadata);

impl Drop for Playback {
    fn drop(&mut self) {
        if let Ok(meta) = fs::symlink_metadata(&self.0)
            && meta.is_file()
            && meta.len() == self.1.len()
            && meta
                .modified()
                .is_ok_and(|time| self.1.modified().ok() == Some(time))
            && same_file(&meta, &self.1)
        {
            let _ = fs::remove_file(&self.0);
        }
    }
}

#[cfg(unix)]
fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    a.created().is_ok_and(|time| b.created().ok() == Some(time))
}

fn launch(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        std::process::Command::new("explorer.exe")
            .arg(path)
            .spawn()
            .map(drop)
    }
    #[cfg(not(windows))]
    {
        crate::services::browse(
            path.to_str()
                .ok_or_else(|| std::io::Error::other("Invalid player path"))?,
        )
    }
}

pub(crate) struct Viewer {
    pub(super) id: String,
    pub(super) owner: Owner,
    pub(super) queued: Option<(Intent, u64)>,
    pub(super) transfer: Option<u64>,
    pub(super) notice: Option<(String, bool)>,
    player: Option<Playback>,
    saved: bool,
}

impl fmt::Debug for Viewer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Video")
            .field("busy", &self.busy())
            .finish_non_exhaustive()
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        graphics::retire();
    }
}

impl Viewer {
    pub(crate) fn open(app: &App, id: &str) -> Option<Self> {
        let owner = Owner::capture(app)?;
        if app.terminal_hidden() || !inventory(app).contains_key(id) {
            return None;
        }
        Some(Self {
            id: id.into(),
            owner,
            queued: None,
            transfer: None,
            notice: None,
            player: None,
            saved: false,
        })
    }

    fn busy(&self) -> bool {
        self.queued.is_some() || self.transfer.is_some()
    }

    fn job(&self, app: &App) -> Option<Job> {
        if !self.owner.current(app) {
            return None;
        }
        let source = inventory(app).remove(&self.id)?;
        Some(current_job(app, &source).clone())
    }

    pub(super) fn interrupt(&mut self) {
        if self.busy() {
            self.queued = None;
            self.transfer = None;
            self.notice = Some(("Local video read interrupted".into(), true));
        }
    }

    pub(super) fn complete(&mut self, intent: Intent, result: Result<Delivery, &'static str>) {
        self.deliver(intent, result, launch);
    }

    fn deliver(
        &mut self,
        intent: Intent,
        result: Result<Delivery, &'static str>,
        open: impl FnOnce(&Path) -> std::io::Result<()>,
    ) {
        self.transfer = None;
        let file = match result {
            Ok(Delivery::Original(file)) => file,
            Err(reason) => {
                self.notice = Some((reason.into(), true));
                return;
            }
            _ => return,
        };
        let Ok(meta) = file.open.metadata() else {
            self.notice = Some(("Could not verify the local copy".into(), true));
            return;
        };
        let Ok(path) = file.publish() else {
            self.notice = Some((
                "Could not save a new copy. No file was replaced.".into(),
                true,
            ));
            return;
        };
        if intent == Intent::Save {
            self.saved = true;
            self.notice = Some((
                format!(
                    "Saved original · {}",
                    terminal::safe(&path.to_string_lossy())
                ),
                false,
            ));
            return;
        }
        let player = Playback(path, meta);
        if open(&player.0).is_err() {
            self.notice = Some((
                "Could not open the system player. Save a copy instead.".into(),
                true,
            ));
            return;
        }
        self.player = Some(player);
        self.notice = Some((
            "Opening in your player · keep this view open during playback".into(),
            false,
        ));
    }
}

struct Control {
    name: &'static str,
    label: String,
    line: usize,
    cols: Range<usize>,
}

fn controls(app: &App, viewer: &Viewer, job: &Job, width: usize) -> Vec<Control> {
    let mut entries = Vec::new();
    let mut col = 2;
    let mut line = 0;
    let mut add = |name, text: &str| {
        let Some(key) = app.keymap.label(name, false) else {
            return;
        };
        let label = format!("{key} {text}");
        let size = terminal::cell_width(&label);
        if col > 2 && col + size > width.saturating_sub(2) {
            line += 1;
            col = 2;
        }
        entries.push(Control {
            name,
            label,
            line,
            cols: col..col + size,
        });
        col += size + 3;
    };
    if viewer.busy() {
        return entries;
    }
    let compose = !crate::composer::worker(app);
    if job.movie.is_some() {
        add(OPEN, "open in player");
        if !viewer.saved {
            add(SAVE, "save");
        }
        if compose {
            add(ATTACH, "attach");
            if job.model == "Omni Flash 1.2" {
                add(EDIT, "edit");
                add(EXTEND, "extend");
            }
            add(SAVE_AS, "save as");
        }
    } else if compose {
        if job.active() {
            add(CANCEL, "cancel");
        }
        if matches!(job.stage, "paused" | "interrupted") {
            add(RESUME, "resume");
        }
    }
    if app
        .videos
        .watches
        .get(&viewer.id)
        .is_some_and(|watch| watch.failure.is_some())
    {
        add(RETRY, "retry read");
    }
    entries
}

fn row(text: &str, ink: Color, background: Color, width: usize) -> Line {
    let label = terminal::trim_cells(&terminal::safe(text), width.saturating_sub(4));
    chrome::line(
        vec![(style(ink, background, false), format!("  {label}"))],
        width,
        background,
    )
}

fn footer_start(controls: &[Control], height: usize) -> usize {
    height
        .saturating_sub(controls.last().map_or(1, |last| last.line + 1))
        .max(1)
}

pub(crate) fn frame(app: &App, viewer: &Viewer, (width, height): (usize, usize)) -> Frame {
    let mut frame = Frame {
        width,
        lines: (0..height).map(|_| chrome::empty(width)).collect(),
        cursor: None,
    };
    if height == 0 || width == 0 {
        return frame;
    }
    let lines = &mut frame.lines;
    if height < 5 || width < 20 {
        lines[0] = chrome::line(
            vec![(
                style(chrome::TEXT, chrome::BAND, false),
                terminal::trim_cells("Esc back", width),
            )],
            width,
            chrome::BAND,
        );
        return frame;
    }
    let heading = terminal::trim_cells("Files and artifacts › Video details", width - 14);
    let gap = width.saturating_sub(terminal::cell_width(&heading) + 12);
    lines[0] = chrome::line(
        vec![
            (
                style(chrome::TEXT, chrome::BAND, true),
                format!("  {heading}"),
            ),
            (
                style(chrome::SUBDUED, chrome::BAND, false),
                format!("{}Esc back  ", " ".repeat(gap)),
            ),
        ],
        width,
        chrome::BAND,
    );
    let Some(job) = viewer.job(app) else {
        lines[2] = row(
            "Video no longer available in this Session",
            chrome::WARNING,
            chrome::BACKGROUND,
            width,
        );
        return frame;
    };
    let actions = controls(app, viewer, &job, width);
    let footer = footer_start(&actions, height);
    if actions.is_empty() {
        let hint = if viewer.busy() {
            "Reading original · Esc to stop"
        } else {
            "Esc back"
        };
        lines[height - 1] = row(hint, chrome::SUBDUED, chrome::BAND, width);
    }
    for (offset, line) in lines[footer..].iter_mut().enumerate() {
        let mut text = String::new();
        for action in actions
            .iter()
            .filter(|a| a.line == offset && a.cols.end <= width.saturating_sub(2))
        {
            if !text.is_empty() {
                text.push_str("   ");
            }
            text.push_str(&action.label);
        }
        if !text.is_empty() {
            *line = row(&text, chrome::ACTIVE, chrome::BAND, width);
        }
    }
    let watch = app
        .videos
        .watches
        .get(&viewer.id)
        .filter(|w| w.job == job && app.videos.current(app));
    let mut details = vec![
        (job.title(), job.color()),
        (job.settings(), chrome::TEXT),
        (job.credits(), chrome::SUBDUED),
    ];
    if let Some(detail) = job.detail() {
        let tone = if job.export == Some("failed") || job.remote || job.stage != "completed" {
            chrome::WARNING
        } else {
            chrome::SUBDUED
        };
        details.push((detail, tone));
    }
    if job.parent.is_some() {
        details.push((
            "New version · original preserved".to_owned(),
            chrome::SUBDUED,
        ));
    }
    if let Some((text, error)) = &viewer.notice {
        details.push((
            text.to_owned(),
            if *error {
                chrome::ERROR
            } else {
                chrome::SUCCESS
            },
        ));
    } else if let Some(reason) = watch.and_then(|watch| watch.failure) {
        details.push((reason.into(), chrome::ERROR));
    } else if actions
        .iter()
        .any(|a| matches!(a.name, ATTACH | CANCEL | RESUME))
    {
        details.push((
            "Job actions add to your draft without sending".into(),
            chrome::SUBDUED,
        ));
    }
    let mut at = if footer >= 10 { 2 } else { 1 };
    for (text, tone) in details {
        for line in crate::projects::wrap(&terminal::safe(&text), width - 4) {
            if at >= footer {
                break;
            }
            lines[at] = row(&line, tone, chrome::BACKGROUND, width);
            at += 1;
        }
    }
    if job.poster.is_some() && active(app) && at < footer {
        let rows = footer - at;
        if app.settings.graphics_mode() == "text" {
            lines[at] = row(
                "Video poster · text fallback mode",
                chrome::SUBDUED,
                chrome::BACKGROUND,
                width,
            );
        } else if let Some(image) = watch.and_then(|w| w.poster.as_ref()) {
            let (cols, height) = app.pictures.fit_cells(image, width - 4, rows);
            let left = (width - cols) / 2;
            let top = at + (rows - height) / 2;
            let Color::Rgb { r, g, b } = chrome::BACKGROUND else {
                return frame;
            };
            for slice in Slice::rows(
                Picture::Ready(image.clone()),
                "Video poster",
                left as u16,
                cols as u16,
                height as u16,
                [r, g, b],
            ) {
                let y = top + usize::from(slice.row);
                lines[y] = chrome::empty(width).with_images(width, vec![slice]);
            }
        } else if watch.is_none_or(|w| w.failure.is_none()) {
            lines[at + rows / 2] = row(
                "Loading poster…",
                chrome::SUBDUED,
                chrome::BACKGROUND,
                width,
            );
        }
    }
    frame
}

pub(crate) fn edit(app: &mut App, key: Key, prefixed: bool, (width, height): (usize, usize)) {
    if matches!(key, Key::Escape | Key::Left | Key::Backspace)
        || matches!(key,Key::Click { row: 0, col } if width < 20 || height < 5 || col >= width.saturating_sub(10))
    {
        files::close_video(app);
        return;
    }
    if !active(app) || matches!(key, Key::Repeat(_)) {
        return;
    }
    let Some(viewer) = files::video(app) else {
        return;
    };
    let Some(job) = viewer.job(app) else { return };
    let actions = controls(app, viewer, &job, width);
    let top = footer_start(&actions, height);
    let commands = app.keymap.commands(prefixed, &key);
    let Some(action) = actions.into_iter().find(|a| commands.contains(&a.name)
        || matches!(key, Key::Click{row,col} if height >= 5 && width >= 20 && row == top+a.line && a.cols.end <= width.saturating_sub(2) && a.cols.contains(&col))) else { return };
    let id = job.id;
    let instruction = match action.name {
        OPEN | SAVE => {
            if let Some(viewer) = files::video_mut(app) {
                viewer.notice = None;
                viewer.queued = Some((
                    if action.name == OPEN {
                        Intent::Open
                    } else {
                        Intent::Save
                    },
                    job.revision,
                ));
            }
            return;
        }
        RETRY => {
            if let Some(watch) = app.videos.watches.get_mut(&id) {
                watch.failure = None;
            }
            return;
        }
        ATTACH => format!("Video source: job {id} in this Session"),
        EDIT => format!("Edit video job {id} with video_gen and preserve the original: "),
        EXTEND => format!("Extend video job {id} with video_gen by "),
        SAVE_AS => format!(
            "Save the original video from job {id} with video_gen without regenerating it, to "
        ),
        CANCEL => format!("Cancel video job {id} with video_gen"),
        RESUME => {
            format!("Resume video job {id} with video_gen without submitting a new generation")
        }
        _ => return,
    };
    if app.draft.append_instruction(&instruction) {
        app.compose_with_media();
    } else if let Some(viewer) = files::video_mut(app) {
        viewer.notice = Some((
            "Shorten the draft before adding this instruction".into(),
            true,
        ));
    }
}
