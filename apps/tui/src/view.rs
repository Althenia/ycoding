use crate::style::Color;
use crate::{
    atelier::{bar_rows, session_header_rows},
    chrome,
    launch::VERSION,
    palette::Command,
    session::{App, Modal, context_estimate_prefix},
    terminal::{self, Frame, Hit, Ink, Line},
    text_selection::{Anchors, Point},
    transcript::{Anchor, HISTORY_STATUS},
    wire::field,
};
use serde_json::Value;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};

const WINDOW: usize = 400;
const LAYOUT_BYTES: usize = 16 * 1024 * 1024;

struct TranscriptBlock<'a> {
    id: &'a str,
    start: usize,
    height: usize,
    lines: std::cell::OnceCell<Arc<[Line]>>,
    deferred: Option<DeferredRows<'a>>,
    changes: Vec<Line>,
    gap_after: bool,
}

enum RowSource<'a> {
    Cached(Arc<Value>),
    Uncached(&'a Value),
}

struct DeferredRows<'a> {
    app: &'a App,
    source: RowSource<'a>,
    root: bool,
    closing: (bool, bool),
    now: u64,
    width: usize,
    selected: Option<crate::find::Match>,
    latest: Option<(&'a str, &'a str)>,
}

impl TranscriptBlock<'_> {
    fn len(&self) -> usize {
        self.height + self.changes.len() + usize::from(self.gap_after)
    }

    fn rows(&self) -> &Arc<[Line]> {
        self.lines.get_or_init(|| {
            let rows = self.deferred.as_ref().unwrap();
            let (message, restore) = match &rows.source {
                RowSource::Cached(value) => {
                    let cache = rows.app.transcript_layout.borrow();
                    let entry = cache
                        .messages
                        .get(self.id)
                        .filter(|entry| Arc::ptr_eq(&entry.message, value));
                    if let Some(entry) = entry
                        && entry.lines.len() == self.height
                    {
                        return Arc::clone(&entry.lines);
                    }
                    (value.as_ref(), entry.is_some())
                }
                RowSource::Uncached(value) => (*value, false),
            };
            let lines: Arc<[Line]> = message_lines(
                rows.app,
                message,
                (rows.root, rows.closing),
                rows.now,
                rows.width,
                (rows.selected.as_ref(), rows.latest),
                &mut Default::default(),
            )
            .into();
            let mut cache = rows.app.transcript_layout.borrow_mut();
            #[cfg(test)]
            {
                cache.constructed += 1;
            }
            if restore {
                cache.restore(self.id, &lines);
            }
            lines
        })
    }
}

struct TranscriptLayout<'a> {
    first: usize,
    at_end: bool,
    len: usize,
    blocks: Vec<TranscriptBlock<'a>>,
    needs_prompt_gap: bool,
}

impl<'a> TranscriptLayout<'a> {
    fn separate_prompt(&mut self) {
        if let Some(previous) = self.blocks.last_mut()
            && self.needs_prompt_gap
        {
            previous.gap_after = true;
            self.len += 1;
            self.needs_prompt_gap = false;
        }
    }

    fn push(&mut self, id: &'a str, lines: Arc<[Line]>, changes: Vec<Line>) {
        self.needs_prompt_gap = false;
        self.push_block(TranscriptBlock {
            id,
            start: self.len,
            height: lines.len(),
            lines: lines.into(),
            deferred: None,
            changes,
            gap_after: false,
        });
    }

    fn push_block(&mut self, block: TranscriptBlock<'a>) {
        if block.len() > 0 {
            self.len += block.len();
            self.blocks.push(block);
        }
    }

    fn block_at(&self, index: usize) -> Option<usize> {
        (index < self.len).then(|| self.blocks.partition_point(|block| block.start <= index) - 1)
    }

    fn anchor_at(&self, index: usize) -> Option<Anchor> {
        let block = &self.blocks[self.block_at(index)?];
        Some(Anchor {
            id: block.id.into(),
            line: index - block.start,
        })
    }

    fn visible(&self, start: usize, rows: usize) -> impl Iterator<Item = Line> + '_ {
        let block = self.block_at(start).unwrap_or(self.blocks.len());
        self.blocks[block..]
            .iter()
            .flat_map(move |block| {
                block
                    .rows()
                    .iter()
                    .chain(&block.changes)
                    .cloned()
                    .chain(block.gap_after.then(|| {
                        let mut gap = Line::new("", Ink::Normal);
                        gap.selectable = terminal::SelectionArea::None;
                        gap
                    }))
                    .skip(start.saturating_sub(block.start))
            })
            .take(rows)
    }
}

#[derive(Default)]
pub(crate) struct TranscriptCache {
    context: Option<LayoutContext<'static>>,
    messages: BTreeMap<String, CachedMessage>,
    limit: usize,
    bytes: usize,
    sequence: u64,
    #[cfg(test)]
    constructed: usize,
}

fn line_storage(lines: &[Line], shared: &mut terminal::SharedBytes) -> usize {
    std::mem::size_of_val(lines)
        + lines
            .iter()
            .map(|line| line.heap_bytes(shared))
            .sum::<usize>()
}

impl TranscriptCache {
    fn remove(&mut self, id: &str) -> Option<CachedMessage> {
        let entry = self.messages.remove(id)?;
        self.bytes -= entry.bytes;
        Some(entry)
    }

    fn prune(&mut self, window: &[&Value]) {
        let present = window
            .iter()
            .filter_map(|message| field(message, "id"))
            .collect::<BTreeSet<_>>();
        self.messages.retain(|id, entry| {
            let keep = present.contains(id.as_str());
            if !keep {
                self.bytes -= entry.bytes;
            }
            keep
        });
    }

    fn make_room(&mut self, bytes: usize) -> bool {
        if self.bytes + bytes <= self.limit {
            return true;
        }
        let keys = self
            .messages
            .values()
            .map(|entry| entry.bytes - entry.line_bytes - entry.markdown_bytes)
            .sum::<usize>();
        if keys + bytes > self.limit {
            return false;
        }
        let mut entries = self
            .messages
            .values_mut()
            .filter(|entry| entry.markdown_bytes > 0 || entry.line_bytes > 0)
            .collect::<Vec<_>>();
        entries.sort_unstable_by_key(|entry| entry.sequence);
        for entry in &mut entries {
            self.bytes -= entry.markdown_bytes;
            entry.bytes -= entry.markdown_bytes;
            entry.markdown_bytes = 0;
            entry.markdown = Default::default();
            if self.bytes + bytes <= self.limit {
                return true;
            }
        }
        for entry in entries {
            self.bytes -= entry.line_bytes;
            entry.bytes -= entry.line_bytes;
            entry.line_bytes = 0;
            entry.lines = Arc::default();
            if self.bytes + bytes <= self.limit {
                return true;
            }
        }
        false
    }

    fn restore(&mut self, id: &str, lines: &Arc<[Line]>) {
        let bytes = line_storage(lines, &mut Default::default());
        if self.make_room(bytes) {
            let entry = self.messages.get_mut(id).unwrap();
            self.sequence += 1;
            entry.sequence = self.sequence;
            entry.lines = Arc::clone(lines);
            entry.line_bytes = bytes;
            entry.bytes += bytes;
            self.bytes += bytes;
        }
    }
}

fn value_bytes(value: &Value) -> usize {
    match value {
        Value::String(text) => text.len(),
        Value::Array(items) => {
            std::mem::size_of_val(items.as_slice()) + items.iter().map(value_bytes).sum::<usize>()
        }
        Value::Object(fields) => {
            fields.len() * size_of::<(String, Value)>()
                + fields
                    .iter()
                    .map(|(name, value)| name.len() + value_bytes(value))
                    .sum::<usize>()
        }
        _ => 0,
    }
}

#[derive(PartialEq)]
struct ShellLayout {
    id: String,
    state: String,
    started: Option<u64>,
    completed: Option<u64>,
}

/// Every App input a cached row depends on. Each frame borrows it from the App and clones
/// only when it differs from the cached context.
#[derive(PartialEq)]
struct LayoutContext<'a> {
    width: usize,
    root: bool,
    directory: Cow<'a, str>,
    title: Cow<'a, Value>,
    models: Cow<'a, [Value]>,
    providers: Cow<'a, [Value]>,
    agents: Cow<'a, [Value]>,
    shells: Vec<ShellLayout>,
    expanded: Cow<'a, BTreeSet<Hit>>,
    theme: Cow<'a, str>,
    thinking: bool,
    grouping: bool,
    diff_wrap: bool,
    diff_preference: Option<bool>,
    still: bool,
    zone: Option<i64>,
}

impl LayoutContext<'_> {
    fn bytes(&self) -> usize {
        size_of::<Self>()
            + self.directory.len()
            + self.theme.len()
            + value_bytes(&self.title)
            + [&self.models, &self.providers, &self.agents]
                .into_iter()
                .map(|items| {
                    std::mem::size_of_val(items.as_ref())
                        + items.iter().map(value_bytes).sum::<usize>()
                })
                .sum::<usize>()
            + self.shells.capacity() * size_of::<ShellLayout>()
            + self
                .shells
                .iter()
                .map(|shell| shell.id.capacity() + shell.state.capacity())
                .sum::<usize>()
            + self.expanded.len() * size_of::<Hit>()
            + self.expanded.iter().map(Hit::heap_bytes).sum::<usize>()
    }

    fn into_owned(self) -> LayoutContext<'static> {
        LayoutContext {
            width: self.width,
            root: self.root,
            directory: Cow::Owned(self.directory.into_owned()),
            title: Cow::Owned(self.title.into_owned()),
            models: Cow::Owned(self.models.into_owned()),
            providers: Cow::Owned(self.providers.into_owned()),
            agents: Cow::Owned(self.agents.into_owned()),
            shells: self.shells,
            expanded: Cow::Owned(self.expanded.into_owned()),
            theme: Cow::Owned(self.theme.into_owned()),
            thinking: self.thinking,
            grouping: self.grouping,
            diff_wrap: self.diff_wrap,
            diff_preference: self.diff_preference,
            still: self.still,
            zone: self.zone,
        }
    }
}

struct CachedMessage {
    bytes: usize,
    markdown_bytes: usize,
    line_bytes: usize,
    height: usize,
    ends_blank: bool,
    sequence: u64,
    message: Arc<Value>,
    closing: (bool, bool),
    time: Option<u64>,
    receipt: Option<(String, Color, bool)>,
    active_part: Option<String>,
    todo_key: Option<(bool, Option<String>)>,
    markdown: crate::message::MarkdownCache,
    lines: Arc<[Line]>,
}

fn dimensions((width, height): (usize, usize)) -> (usize, usize, usize) {
    let inset = if width >= 12 { 3 } else { 0 };
    (width.saturating_sub(inset * 2).max(1), height, inset)
}

pub(crate) fn captured_picker_rows(
    group: &Value,
    size: (usize, usize),
    split: Option<bool>,
    wrap: bool,
) -> Vec<Line> {
    let (width, _, _) = dimensions(size);
    let Some(path) = field(group, "path") else {
        return vec![Line::new("Diff unavailable", Ink::Subdued)];
    };
    let mut rows = Vec::new();
    for file in group["files"].as_array().into_iter().flatten() {
        if field(file, "path") != Some(path) {
            continue;
        }
        let patch = field(file, "diff")
            .filter(|_| file["unavailable"] != true)
            .map(|text| crate::message::captured_diff(text, path, width, split, wrap))
            .unwrap_or_default();
        if patch.is_empty() {
            rows.push(Line::new("Diff unavailable", Ink::Subdued));
        } else {
            rows.extend(patch);
        }
    }
    if rows.is_empty() {
        rows.push(Line::new("Diff unavailable", Ink::Subdued));
    }
    rows
}

pub(crate) const REPAIR_NOTICE: &str = "repair-notice";

pub(crate) fn repair_lines(notice: &str, width: usize) -> Vec<Line> {
    let mut lines = crate::projects::wrap(&terminal::safe(notice), width)
        .into_iter()
        .map(|line| Line::new(line, Ink::Warning))
        .collect::<Vec<_>>();
    let mut gap = Line::new("", Ink::Normal);
    gap.selectable = terminal::SelectionArea::None;
    lines.push(gap);
    lines
}

fn transcript(app: &App, width: usize) -> TranscriptLayout<'_> {
    let resident = &app.transcript.messages;
    let sequence = crate::recall::Sequence::new(app);
    let count = sequence.len();
    let message = |index: usize| sequence.get(index);
    let start = match app.transcript.anchor.as_ref() {
        Some(anchor) if anchor.id == HISTORY_STATUS || anchor.id == REPAIR_NOTICE => 0,
        anchor => anchor
            .and_then(|anchor| sequence.position(&anchor.id))
            .map_or(count.saturating_sub(WINDOW), |index| {
                index.saturating_sub(WINDOW / 2)
            }),
    };
    let end = (start + WINDOW).min(count);
    let messages = (start..end).map(message).collect::<Vec<_>>();
    let latest_todo = std::cell::OnceCell::new();
    let replaced_activations = messages
        .iter()
        .filter(|message| message["type"] == "recall")
        .flat_map(|entry| crate::recall::activation_ids(entry))
        .collect::<BTreeSet<_>>();
    let root = app.transcript.info["parentID"].is_null();
    let closing = (!app.transcript.running)
        .then(|| {
            app.transcript
                .newest()
                .iter()
                .rev()
                .find(|message| message["type"] == "assistant")
                .and_then(|message| field(message, "id"))
        })
        .flatten();
    let background = app.subagents > 0 || crate::composer::running(app) > 0;
    let now = app
        .transcript
        .clock
        .unwrap_or_else(|| app.presentation_time());
    let active = crate::find::active(app);
    let context = LayoutContext {
        width,
        root,
        directory: Cow::Borrowed(&app.location.directory),
        title: Cow::Borrowed(&app.transcript.info["title"]),
        models: Cow::Borrowed(&app.models),
        providers: Cow::Borrowed(&app.providers),
        agents: Cow::Borrowed(&app.agents),
        shells: app
            .shells
            .iter()
            .map(|shell| ShellLayout {
                id: shell.id.clone(),
                state: shell.state(),
                started: shell.info["time"]["started"].as_u64(),
                completed: shell.info["time"]["completed"].as_u64(),
            })
            .collect(),
        expanded: Cow::Borrowed(&app.expanded_changes),
        theme: Cow::Borrowed(crate::history::theme(app)),
        thinking: app.settings.thinking_hidden(),
        grouping: app.settings.grouping(),
        diff_wrap: app.settings.diff_wrap(),
        diff_preference: app.settings.diff_viewer().2,
        still: app.transcript.still || !app.settings.animations(),
        zone: app.transcript.zone,
    };
    let mut cache = app.transcript_layout.borrow_mut();
    if cache.context.as_ref() != Some(&context) {
        cache.messages.clear();
        cache.bytes = 0;
        cache.limit = LAYOUT_BYTES.saturating_sub(context.bytes());
        cache.context = (cache.limit > 0).then(|| context.into_owned());
    }
    let mut pruned = false;
    let mut measured = VecDeque::new();
    let mut measured_bytes = 0;
    let mut result = TranscriptLayout {
        first: start,
        at_end: end == count && !app.transcript.away(),
        len: 0,
        blocks: Vec::with_capacity(messages.len() + 1),
        needs_prompt_gap: false,
    };
    if start == 0
        && app.transcript.before.is_none()
        && let Some(notice) = &app.repair_notice
    {
        result.push(
            REPAIR_NOTICE,
            repair_lines(notice, width).into(),
            Vec::new(),
        );
    }
    let history = if app.paging {
        Some("Loading older history…")
    } else if start > 0 {
        Some("Earlier loaded history available")
    } else if app.transcript.before.is_some() {
        Some("Load older history")
    } else if !app.transcript.loaded_older() {
        None
    } else {
        Some("Beginning of history")
    };
    if let Some(label) = history {
        result.push(
            HISTORY_STATUS,
            Arc::new([crate::message::history(label, width + 2)]),
            Vec::new(),
        );
    }
    let mut captured: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
    for group in &app.changes {
        if let Some(id) = field(group, "placementMessageID") {
            captured.entry(id).or_default().push(group);
        }
    }
    for &message in &messages {
        let Some(id) = field(message, "id") else {
            continue;
        };
        if message["type"] == "skill" && replaced_activations.contains(id) {
            continue;
        }
        let closing = {
            let last = closing == Some(id);
            (last, last && background)
        };
        let selected = active.as_ref().filter(|found| found.message == id);
        let still = app.transcript.still || !app.settings.animations();
        let sending = message["type"] == "user" && app.is_submission_sending(id);
        let time = crate::message::clock_sample(message, still, &app.shells, sending, now);
        let receipt = (message["type"] == "user").then(|| {
            let receipt = crate::message::receipt(app, message, now, still);
            (receipt.label, receipt.color, receipt.retry)
        });
        let has_todo = message["content"]
            .as_array()
            .is_some_and(|parts| parts.iter().any(crate::message::completed_todo));
        let latest = if has_todo {
            *latest_todo.get_or_init(|| crate::message::latest_todo(resident))
        } else {
            None
        };
        let todo_key = has_todo.then(|| {
            (
                latest.is_some(),
                latest.and_then(|(message, part)| (message == id).then(|| part.to_owned())),
            )
        });
        let cached = cache.messages.get(id).filter(|entry| {
            entry.message.as_ref() == message
                && entry.closing == closing
                && entry.time == time
                && entry.receipt == receipt
                && entry.todo_key == todo_key
                && entry.active_part.as_deref() == selected.map(|found| found.part.as_str())
        });
        let (height, ends_blank, source) = if let Some(entry) = cached {
            (
                entry.height,
                entry.ends_blank,
                RowSource::Cached(Arc::clone(&entry.message)),
            )
        } else {
            let mut markdown = cache
                .remove(id)
                .map(|entry| entry.markdown)
                .unwrap_or_default();
            let lines: Arc<[Line]> = message_lines(
                app,
                message,
                (root, closing),
                now,
                width,
                (selected, latest),
                &mut markdown,
            )
            .into();
            let mut shared = terminal::SharedBytes::default();
            let key_bytes = size_of::<(String, CachedMessage)>()
                + size_of::<Value>()
                + id.len()
                + value_bytes(message)
                + receipt.as_ref().map_or(0, |(text, _, _)| text.capacity())
                + selected.map_or(0, |found| found.part.len())
                + todo_key
                    .as_ref()
                    .and_then(|(_, part)| part.as_ref())
                    .map_or(0, String::capacity);
            let ends_blank = lines.last().is_some_and(Line::blank);
            let rendered_bytes = line_storage(&lines, &mut shared);
            let mut line_bytes = rendered_bytes;
            let mut markdown_bytes = markdown.heap_bytes(&mut shared);
            if key_bytes <= cache.limit {
                if !pruned
                    && (cache.bytes + key_bytes + line_bytes + markdown_bytes > cache.limit
                        || cache.messages.len() >= WINDOW * 2)
                {
                    cache.prune(&messages);
                    pruned = true;
                }
                if !cache.make_room(key_bytes + line_bytes) {
                    line_bytes = 0;
                }
                if line_bytes == 0
                    || cache.bytes + key_bytes + line_bytes + markdown_bytes > cache.limit
                {
                    markdown = Default::default();
                    markdown_bytes = 0;
                }
                let bytes = key_bytes + line_bytes + markdown_bytes;
                if cache.bytes + bytes <= cache.limit && cache.messages.len() < WINDOW * 2 {
                    cache.sequence += 1;
                    let sequence = cache.sequence;
                    cache.bytes += bytes;
                    cache.messages.insert(
                        id.into(),
                        CachedMessage {
                            bytes,
                            markdown_bytes,
                            line_bytes,
                            height: lines.len(),
                            ends_blank,
                            sequence,
                            message: Arc::new(message.clone()),
                            closing,
                            time,
                            receipt,
                            active_part: selected.map(|found| found.part.clone()),
                            todo_key,
                            markdown,
                            lines: if line_bytes > 0 {
                                Arc::clone(&lines)
                            } else {
                                Arc::default()
                            },
                        },
                    );
                }
            }
            #[cfg(test)]
            {
                cache.constructed += 1;
            }
            let height = lines.len();
            let source = match cache.messages.get(id) {
                Some(entry) => RowSource::Cached(Arc::clone(&entry.message)),
                None => {
                    if height > 0 && cache.bytes + rendered_bytes <= cache.limit {
                        measured_bytes += rendered_bytes;
                        measured.push_back((result.blocks.len(), lines, rendered_bytes));
                    }
                    RowSource::Uncached(message)
                }
            };
            while cache.bytes + measured_bytes > cache.limit {
                let (_, _, bytes) = measured.pop_front().unwrap();
                measured_bytes -= bytes;
            }
            (height, ends_blank, source)
        };
        let changes = captured_lines(app, &captured, id, width);
        if height > 0 && message["type"] == "user" {
            result.separate_prompt();
        }
        if height > 0 || !changes.is_empty() {
            result.needs_prompt_gap =
                message["type"] != "user" && !changes.last().map_or(ends_blank, Line::blank);
        }
        result.push_block(TranscriptBlock {
            id,
            start: result.len,
            height,
            lines: Default::default(),
            deferred: Some(DeferredRows {
                app,
                source,
                root,
                closing,
                now,
                width,
                selected: selected.cloned(),
                latest,
            }),
            changes,
            gap_after: false,
        });
    }
    for (index, lines, _) in measured {
        result.blocks[index].lines = lines.into();
    }
    if result.at_end {
        let still = app.transcript.still || !app.settings.animations();
        for pending in &app.transcript.pending {
            let Some(id) = field(pending, "id") else {
                continue;
            };
            if pending["type"] != "user"
                || app.transcript.find(id).is_some()
                || app.submission(id).is_some()
            {
                continue;
            }
            let text = field(&pending["data"], "text").unwrap_or_default();
            let receipt = crate::message::receipt(app, pending, now, still);
            result.separate_prompt();
            result.push(
                id,
                crate::message::user_as(
                    true,
                    text,
                    pending["data"]["files"]
                        .as_array()
                        .map_or(&[], Vec::as_slice),
                    pending["data"]["metadata"]["skills"]
                        .as_array()
                        .map_or(&[], Vec::as_slice),
                    &receipt,
                    width + 2,
                    crate::history::theme(app),
                    now,
                    still,
                )
                .into(),
                Vec::new(),
            );
        }
        for submission in app.local_submissions() {
            if app.transcript.find(&submission.id).is_some() {
                continue;
            }
            let message = serde_json::json!({"id": submission.id, "type": "user", "time": {}});
            let label = crate::message::receipt(app, &message, now, still);
            result.separate_prompt();
            result.push(
                &submission.id,
                crate::message::user_as(
                    true,
                    submission.text(),
                    &submission.files(),
                    submission.skills(),
                    &label,
                    width + 2,
                    crate::history::theme(app),
                    now,
                    still,
                )
                .into(),
                Vec::new(),
            );
        }
    }
    result
}

fn captured_lines(
    app: &App,
    captured: &BTreeMap<&str, Vec<&Value>>,
    id: &str,
    width: usize,
) -> Vec<Line> {
    let mut changes = Vec::new();
    if let Some(groups) = captured.get(id) {
        let hit = Hit::Change {
            message: id.into(),
            path: None,
        };
        let expanded = app.expanded_changes.contains(&hit);
        let breakdown = ["created", "modified", "deleted"]
            .into_iter()
            .filter_map(|status| {
                let n = groups.iter().filter(|g| g["status"] == status).count();
                (n > 0).then(|| format!("{n} {status}"))
            })
            .collect::<Vec<_>>()
            .join(" · ");
        let label = format!(
            "   {}  Captured changes {} {}",
            if expanded { "-" } else { "+" },
            groups.len(),
            if groups.len() == 1 { "file" } else { "files" }
        );
        changes.push(Line::new("", Ink::Normal));
        changes.push(Line::new(spaced(&label, &breakdown, width), Ink::Subdued).action(hit));
        if expanded {
            for group in groups {
                let Some(path) = field(group, "path") else {
                    continue;
                };
                let hit = Hit::Change {
                    message: id.into(),
                    path: Some(path.into()),
                };
                let expanded = app.expanded_changes.contains(&hit);
                let counts = [("additions", "+"), ("deletions", "−")]
                    .into_iter()
                    .filter_map(|(k, sign)| {
                        group[k]
                            .as_u64()
                            .filter(|n| *n > 0)
                            .map(|n| format!("{sign}{n}"))
                    })
                    .collect::<Vec<_>>()
                    .join("   ");
                let label = format!("     {}  {path}", if expanded { "-" } else { "+" });
                changes.push(Line::new(spaced(&label, &counts, width), Ink::Normal).action(hit));
                if expanded {
                    for file in group["files"].as_array().into_iter().flatten() {
                        if let Some(text) = field(file, "diff") {
                            changes.extend(crate::message::captured_diff(
                                text,
                                path,
                                width,
                                app.settings.diff_viewer().2,
                                app.settings.diff_wrap(),
                            ));
                        } else {
                            changes.push(Line::new("      Diff unavailable", Ink::Subdued));
                        }
                    }
                }
            }
        }
    }
    changes
}

fn message_lines(
    app: &App,
    message: &Value,
    (root, (closing, waiting)): (bool, (bool, bool)),
    now: u64,
    width: usize,
    (active_find, latest_todo): (Option<&crate::find::Match>, Option<(&str, &str)>),
    markdown_cache: &mut crate::message::MarkdownCache,
) -> Vec<Line> {
    let width = width + 2;
    let mut context = crate::message::Assistant {
        app,
        root,
        closing,
        waiting,
        now,
        still: app.transcript.still || !app.settings.animations(),
        active_find,
        latest_todo,
        markdown_cache,
    };
    match field(message, "type") {
        Some("recall") => {
            let hit = Hit::Toggle {
                message: field(message, "id").unwrap_or_default().into(),
                part: "recall".into(),
                target: "recall".into(),
            };
            let withheld = Hit::Toggle {
                message: field(message, "id").unwrap_or_default().into(),
                part: "recall-withheld".into(),
                target: "recall".into(),
            };
            let mut lines = crate::recall::lines(
                message,
                app.expanded_changes.contains(&hit),
                app.expanded_changes.contains(&withheld),
                width.saturating_sub(2),
            );
            for line in &mut lines {
                if !line.spans.is_empty() {
                    line.text.insert_str(0, "   ");
                    line.spans
                        .insert(0, (crate::style::ContentStyle::default(), "   ".into()));
                }
            }
            if !lines.is_empty() {
                let end = lines.len()
                    - usize::from(lines.last().is_some_and(|line| line.text.trim().is_empty()));
                lines.insert(end, crate::message::activity_border(width + 4, true));
                lines.splice(
                    0..0,
                    [
                        Line::new("", Ink::Normal),
                        crate::message::activity_border(width + 4, false),
                    ],
                );
            }
            lines
        }
        Some("user") => {
            let still = app.transcript.still || !app.settings.animations();
            let mut lines = crate::message::user_as(
                true,
                message["text"].as_str().unwrap_or_default(),
                message["files"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or(&[]),
                message["metadata"]["skills"]
                    .as_array()
                    .map_or(&[], Vec::as_slice),
                &crate::message::receipt(app, message, now, still),
                width,
                crate::history::theme(app),
                now,
                still,
            );
            terminal::mark(&mut lines, 1, terminal::Node::Prompt);
            lines
        }
        Some("assistant") => crate::message::assistant(&mut context, message, width),
        _ => crate::message::other(&context, message, width),
    }
}

fn transcript_start(app: &App, layout: &TranscriptLayout<'_>, height: usize) -> usize {
    let tail = layout.len.saturating_sub(height);
    let anchor = app.transcript.anchor.as_ref();
    let aligned = anchor.is_some_and(|anchor| app.navigation.aligned.as_ref() == Some(&anchor.id));
    anchor
        .and_then(|anchor| {
            layout
                .blocks
                .iter()
                .find(|block| block.id == anchor.id && anchor.line < block.len())
                .map(|block| block.start + anchor.line)
                .or_else(|| {
                    layout
                        .blocks
                        .iter()
                        .rfind(|block| block.id == anchor.id)
                        .map(|block| block.start + block.len() - 1)
                })
        })
        .map_or(tail, |position| {
            if aligned {
                position
            } else {
                position.min(tail)
            }
        })
}

/// The Focus transcript spans the full sheet, from column 3 to 2 columns before the edge, less
/// the scrollbar when it shows.
fn transcript_width(app: &App, width: usize) -> usize {
    if app.settings.scrollbar() && app.id.is_some() {
        width.saturating_sub(3).max(1)
    } else {
        width.max(1)
    }
}

fn scrollbar(lines: &mut [Line], width: usize, column: usize, total: usize, start: usize) {
    let height = lines.len();
    if height == 0 {
        return;
    }
    let track = height * 2;
    let range = total.saturating_sub(height);
    let size = if range == 0 {
        track
    } else {
        (track / (range + 1)).clamp(1, track)
    };
    let begin = if range == 0 {
        0
    } else {
        (start.min(range) as f64 / range as f64 * (track - size) as f64).round() as usize
    };
    let end = begin + size;
    let background = crate::chrome::BAND;
    let thumb = crate::chrome::BORDER;
    for (row, line) in lines.iter_mut().enumerate() {
        let cell = (row * 2, row * 2 + 2);
        let covered = end.min(cell.1).saturating_sub(begin.max(cell.0));
        let glyph = match covered {
            0 => " ",
            1 if begin.max(cell.0) == cell.0 => "▀",
            1 => "▄",
            _ => "█",
        };
        paint(
            line,
            width,
            column,
            glyph,
            crate::dialog::style(thumb, background, false),
        );
    }
}

pub(crate) fn paint(
    line: &mut Line,
    width: usize,
    column: usize,
    glyph: &str,
    style: crate::style::ContentStyle,
) {
    let mut cells = terminal::cells(line, width);
    let Some(cell) = cells.get_mut(column) else {
        return;
    };
    *cell = (style, glyph.into());
    let mut spans: Vec<(crate::style::ContentStyle, String)> = Vec::new();
    for (style, text) in cells.into_iter().filter(|(_, text)| !text.is_empty()) {
        match spans.last_mut() {
            Some((last, value)) if *last == style => value.push_str(&text),
            _ => spans.push((style, text)),
        }
    }
    line.text = spans.iter().map(|(_, text)| text.as_str()).collect();
    line.spans = spans;
}

fn normal_body_height(app: &App, width: usize, height: usize) -> usize {
    if height < 4 {
        return 0;
    }
    let max = ((height - 3) / 3).clamp(1, 5);
    let composer = app.draft.view(width.saturating_sub(2), max).0.len().max(1);
    height.saturating_sub(3 + composer)
}

fn spaced(left: &str, right: &str, width: usize) -> String {
    let right = terminal::trim_cells(right, width);
    let left = terminal::trim_cells(left, width.saturating_sub(terminal::cell_width(&right) + 1));
    let gap = width.saturating_sub(terminal::cell_width(&left) + terminal::cell_width(&right));
    format!("{left}{}{right}", " ".repeat(gap))
}

#[allow(clippy::too_many_arguments)]
fn shell_frame(
    shell: &crate::shell::Shell,
    project: &str,
    text: &str,
    notice: &str,
    back: usize,
    keys: &crate::keymap::Keymap,
    size: (usize, usize),
    now: u64,
) -> Frame {
    let (width, height, inset) = dimensions(size);
    let pad = " ".repeat(inset);
    let elapsed = crate::shell::elapsed(&shell.info, now);
    let pid = shell.info["pid"].as_u64().map(|pid| format!("pid {pid}"));
    let title = format!(
        "y. ycoding · {}{}",
        shell.label,
        pid.as_ref()
            .map_or(String::new(), |pid| format!(" · {pid}"))
    );
    let state = shell.state();
    let status = if state == shell.status() || elapsed.is_empty() {
        format!("{state} {elapsed}").trim_end().to_owned()
    } else {
        format!("{state} · {elapsed}")
    };
    let mut lines = vec![
        Line::new("", Ink::Normal),
        Line::new(spaced(&title, &status, width), Ink::Mint),
        Line::new("", Ink::Normal),
        Line::new(shell.command(), Ink::Primary),
    ];
    let metadata_height = if height >= 24 { 11 } else { 0 };
    let footer = height.saturating_sub(3);
    let metadata = footer.saturating_sub(metadata_height);
    lines.resize_with(7.min(metadata), || Line::new("", Ink::Normal));
    if !notice.is_empty() {
        lines.push(Line::new(notice, Ink::Warning));
    }
    let rows = terminal::wrap(
        if text.is_empty() {
            "No captured output"
        } else {
            text
        },
        width,
    );
    let room = metadata.saturating_sub(lines.len());
    let start = rows.len().saturating_sub(room).saturating_sub(back);
    lines.extend(
        rows.into_iter()
            .skip(start)
            .take(room)
            .map(|row| Line::new(row, Ink::Normal)),
    );
    lines.resize_with(metadata, || Line::new("", Ink::Normal));
    if metadata_height > 0 {
        lines.resize_with(metadata + 3, || Line::new("", Ink::Composer));
        let cols = if width >= 150 {
            [48, 47, 47]
        } else {
            [width / 4, width / 4, width / 4]
        };
        let cells = |parts: [&str; 4]| {
            let mut row = String::new();
            for (index, part) in parts.into_iter().enumerate() {
                let len = cols
                    .get(index)
                    .copied()
                    .unwrap_or(width.saturating_sub(cols.iter().sum()));
                let cell = terminal::trim_cells(part, len.saturating_sub(1));
                row.push_str(&cell);
                if index < 3 {
                    row.push_str(&" ".repeat(len.saturating_sub(terminal::cell_width(&cell))));
                }
            }
            row
        };
        lines.push(Line::new(
            cells(["Owner", "Status", "Started", "Capture"]),
            Ink::Composer,
        ));
        lines.push(Line::new("", Ink::Composer));
        lines.push(Line::new(
            cells([
                &shell.label,
                &state,
                &format!("{elapsed} ago"),
                field(&shell.info, "file").unwrap_or_default(),
            ]),
            Ink::Composer,
        ));
        if let Some(directory) = field(&shell.info, "cwd") {
            lines.push(Line::new("", Ink::Composer));
            lines.push(Line::new(
                cells(["Session", "Directory", "Project", "Machine"]),
                Ink::Composer,
            ));
            lines.push(Line::new(
                cells([&shell.session, directory, project, "This machine"]),
                Ink::Composer,
            ));
        }
        lines.resize_with(footer, || Line::new("", Ink::Composer));
    }
    lines.push(Line::new("", Ink::Normal));
    let left = [Some(shell.id.as_str()), pid.as_deref(), Some(&shell.label)]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("  ");
    let leading = if shell.status() == "running" {
        Some(keys.shell_kill_hint())
            .filter(|key| !key.is_empty())
            .map(|key| format!("{key} kill"))
    } else {
        Some("x remove · End latest".into())
    };
    let back_key = keys.shell_back_hint();
    let right = [
        leading,
        (!back_key.is_empty()).then(|| format!("{back_key} back")),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    lines.push(Line::new(spaced(&left, &right, width), Ink::Subdued));
    lines.push(Line::new("", Ink::Normal));
    lines.truncate(height);
    for line in &mut lines {
        line.text = format!(
            "{pad}{}",
            terminal::trim_cells(&terminal::safe(&line.text), width)
        );
    }
    if shell.tone() != crate::chrome::SUCCESS
        && let Some(row) = lines.get_mut(1)
        && let Some(head) = row.text.strip_suffix(&status)
    {
        let style = |color| crate::dialog::style(color, crate::chrome::BACKGROUND, false);
        row.spans = vec![
            (style(crate::chrome::SUCCESS), head.to_owned()),
            (style(shell.tone()), status),
        ];
    }
    Frame {
        width: size.0,
        lines,
        cursor: None,
    }
}

pub(crate) fn shell_history(text: &str, size: (usize, usize)) -> usize {
    let (width, height, _) = dimensions(size);
    terminal::wrap(text, width)
        .len()
        .saturating_sub(height.saturating_sub(if height >= 24 { 21 } else { 10 }))
}

pub(crate) fn chat_rows(app: &App, size: (usize, usize)) -> usize {
    chat_geometry(app, size).1
}

pub(crate) fn chat_geometry(app: &App, size: (usize, usize)) -> (usize, usize) {
    if size.1 >= 14 {
        let layout = SessionGeometry::new(app, size);
        return (layout.content_width, layout.chat_rows());
    }
    let (width, height, _) = dimensions(size);
    (width, normal_body_height(app, width, height))
}

pub(crate) fn message_starts(app: &App, size: (usize, usize)) -> (Vec<(String, usize)>, usize) {
    let (width, rows) = chat_geometry(app, size);
    let layout = transcript(app, width);
    let start = transcript_start(app, &layout, rows.max(1));
    let mut seen = BTreeSet::new();
    let starts = layout
        .blocks
        .iter()
        .filter(|block| seen.insert(block.id))
        .map(|block| (block.id.into(), block.start))
        .collect();
    (starts, start)
}

pub(crate) fn scroll(app: &mut App, size: (usize, usize), back: bool, step: Option<usize>) -> bool {
    let geometry = chat_geometry(app, size);
    scroll_chat(app, geometry, back, step)
}

pub(crate) fn scroll_chat(
    app: &mut App,
    (width, rows): (usize, usize),
    back: bool,
    step: Option<usize>,
) -> bool {
    let rows = rows.max(1);
    let layout = transcript(app, width);
    let current = transcript_start(app, &layout, rows);
    let tail = layout.len.saturating_sub(rows);
    let step = step.unwrap_or_else(|| rows.saturating_sub(1).max(1));
    let next = if back {
        current.saturating_sub(step)
    } else {
        current.saturating_add(step).min(tail)
    };
    let anchor = if !back && next >= tail && layout.at_end {
        None
    } else {
        layout.anchor_at(if next == 0 && layout.first > 0 {
            1
        } else {
            next
        })
    };
    let older = back && layout.first == 0 && next <= 2;
    crate::navigate::scrolled(app);
    app.transcript.anchor = anchor;
    older
}

pub(crate) struct TranscriptViewport {
    pub top: usize,
    pub rows: usize,
    pub start: usize,
    pub columns: std::ops::Range<usize>,
    offset: usize,
    width: usize,
}

pub(crate) fn transcript_viewport(app: &App, size: (usize, usize)) -> Option<TranscriptViewport> {
    viewport_layout(app, size).map(|(viewport, _)| viewport)
}

fn viewport_layout(
    app: &App,
    size: (usize, usize),
) -> Option<(TranscriptViewport, TranscriptLayout<'_>)> {
    if size.1 < 14
        || app.dot_thread.is_some()
        || app.frontend_route().is_some()
        || (app.id.is_none() && !app.has_local_submissions())
    {
        return None;
    }
    let layout = SessionGeometry::new(app, size);
    let answer = decision_dock(app, size)
        .is_none()
        .then(|| app.answer_question())
        .flatten();
    let rows = if crate::composer::worker(app) && answer.is_some() {
        0
    } else {
        let questions = answer.as_ref().map_or(0, |question| {
            child_question_lines(app, question, layout.main, layout.chat_rows(), true).len()
        });
        layout.chat_rows().saturating_sub(questions)
    };
    if rows == 0 {
        return None;
    }
    let all = transcript(app, layout.content_width);
    if all.len == 0 {
        return None;
    }
    Some((
        TranscriptViewport {
            top: layout.header_rows + layout.sibling_rows,
            rows,
            start: transcript_start(app, &all, rows),
            columns: transcript_columns(app, size),
            offset: track(app, size.0).start,
            width: layout.content_width,
        },
        all,
    ))
}

fn resolve_point(layout: &TranscriptLayout<'_>, point: &Point) -> Option<usize> {
    layout
        .blocks
        .iter()
        .find(|block| block.id == point.id && point.line < block.len())
        .map(|block| block.start + point.line)
}

fn shift(line: &mut Line, offset: usize) {
    if offset == 0 {
        return;
    }
    let pad = " ".repeat(offset);
    line.text.insert_str(0, &pad);
    if !line.spans.is_empty() {
        line.spans.insert(
            0,
            (
                crate::dialog::style(chrome::TEXT, chrome::BACKGROUND, false),
                pad,
            ),
        );
    }
    for link in &mut line.links {
        link.cols.start += offset;
        link.cols.end += offset;
    }
    for pos in &mut line.skill_dollars {
        *pos += offset;
    }
    if let terminal::SelectionArea::Text(range) = &mut line.selectable {
        range.start += offset;
        range.end += offset;
    }
    line.copy = line.copy.shifted(offset);
    for image in &mut line.images {
        image.col = image.col.saturating_add(offset as u16);
    }
    if let Some(Hit::SubagentTask { right, .. }) = &mut line.hit {
        *right += offset;
    }
}

fn displayed(mut line: Line, viewport: &TranscriptViewport) -> Line {
    let width = viewport.width;
    if line.spans.is_empty() {
        line.text = format!(
            "   {}",
            terminal::trim_cells(&terminal::safe(&line.text), width)
        );
    }
    shift(&mut line, viewport.offset);
    line
}

fn point_at(layout: &TranscriptLayout<'_>, index: usize, col: usize) -> Option<Point> {
    let anchor = layout.anchor_at(index)?;
    Some(Point {
        id: anchor.id,
        line: anchor.line,
        col,
    })
}

pub(crate) fn transcript_point(
    app: &App,
    size: (usize, usize),
    (row, col): (usize, usize),
    clamp: bool,
) -> Option<Point> {
    let (viewport, layout) = viewport_layout(app, size)?;
    let last_col = viewport.columns.end.checked_sub(1)?;
    let bottom = viewport.top + viewport.rows;
    let inside = (viewport.top..bottom).contains(&row) && viewport.columns.contains(&col);
    if !inside && !clamp {
        return None;
    }
    let (row, col) = if row < viewport.top {
        (viewport.top, viewport.columns.start)
    } else if row >= bottom {
        (bottom - 1, last_col)
    } else {
        (row, col.clamp(viewport.columns.start, last_col))
    };
    let index = viewport.start + row - viewport.top;
    if index >= layout.len {
        return clamp
            .then(|| point_at(&layout, layout.len - 1, last_col))
            .flatten();
    }
    point_at(&layout, index, col)
}

pub(crate) fn visible_messages(app: &App, size: (usize, usize)) -> Vec<(String, usize)> {
    let Some((viewport, layout)) = viewport_layout(app, size) else {
        return Vec::new();
    };
    let mut seen = BTreeSet::new();
    (0..viewport.rows)
        .filter_map(|row| {
            let anchor = layout.anchor_at(viewport.start + row)?;
            seen.insert(anchor.id.clone())
                .then_some((anchor.id, viewport.top + row))
        })
        .collect()
}

pub(crate) fn rendered_message(app: &App, size: (usize, usize), id: &str) -> Vec<Line> {
    let Some((viewport, layout)) = viewport_layout(app, size) else {
        return Vec::new();
    };
    layout
        .blocks
        .iter()
        .filter(|block| block.id == id)
        .flat_map(|block| block.rows().iter().chain(&block.changes).cloned())
        .map(|line| displayed(line, &viewport))
        .collect()
}

pub(crate) fn transcript_line(app: &App, size: (usize, usize), point: &Point) -> Option<Line> {
    let (viewport, layout) = viewport_layout(app, size)?;
    let index = resolve_point(&layout, point)?;
    layout
        .visible(index, 1)
        .next()
        .map(|line| displayed(line, &viewport))
}

pub(crate) fn transcript_paragraph(
    app: &App,
    size: (usize, usize),
    point: &Point,
) -> Option<(Point, Point)> {
    let (viewport, layout) = viewport_layout(app, size)?;
    let index = resolve_point(&layout, point)?;
    let line = |at: usize| {
        layout
            .visible(at, 1)
            .next()
            .map(|line| displayed(line, &viewport))
    };
    let wrapped = |line: &Line| matches!(line.copy, terminal::CopyMeta::SoftWrap { .. });
    let mut first = index;
    while first > 0 && line(first).is_some_and(|line| wrapped(&line)) {
        first -= 1;
    }
    let mut last = index;
    while line(last + 1).is_some_and(|line| wrapped(&line)) {
        last += 1;
    }
    let start = crate::text_selection::line_bounds(&line(first)?, size.0, &viewport.columns)?.start;
    let end = crate::text_selection::line_bounds(&line(last)?, size.0, &viewport.columns)?.end;
    Some((
        point_at(&layout, first, start)?,
        point_at(&layout, last, end.saturating_sub(1))?,
    ))
}

fn ordered_points(
    layout: &TranscriptLayout<'_>,
    anchors: &Anchors,
) -> Option<((usize, usize), (usize, usize))> {
    let a = (resolve_point(layout, &anchors.anchor)?, anchors.anchor.col);
    let b = (resolve_point(layout, &anchors.head)?, anchors.head.col);
    Some(if a <= b { (a, b) } else { (b, a) })
}

pub(crate) fn transcript_text(
    app: &App,
    size: (usize, usize),
    anchors: &Anchors,
) -> Option<String> {
    if anchors.size != size {
        return None;
    }
    let (viewport, layout) = viewport_layout(app, size)?;
    let (a, b) = ordered_points(&layout, anchors)?;
    let lines = layout
        .visible(a.0, b.0 - a.0 + 1)
        .map(|line| displayed(line, &viewport))
        .collect::<Vec<_>>();
    Some(crate::text_selection::extract_lines(
        &lines,
        size.0,
        ((0, a.1), (b.0 - a.0, b.1)),
        &viewport.columns,
        false,
        false,
    ))
}

fn highlight_transcript(
    app: &App,
    size: (usize, usize),
    selection: &crate::text_selection::Selection,
    frame: &mut Frame,
) {
    let Some(anchors) = selection
        .transcript
        .as_ref()
        .filter(|anchors| anchors.size == size)
    else {
        return;
    };
    let Some((viewport, layout)) = viewport_layout(app, size) else {
        return;
    };
    let Some((a, b)) = ordered_points(&layout, anchors) else {
        return;
    };
    let end_index = viewport.start + viewport.rows;
    if b.0 < viewport.start || a.0 >= end_index {
        return;
    }
    let start = if a.0 < viewport.start {
        (viewport.top, viewport.columns.start)
    } else {
        (viewport.top + a.0 - viewport.start, a.1)
    };
    let end = if b.0 >= end_index {
        (
            viewport.top + viewport.rows - 1,
            viewport.columns.end.saturating_sub(1),
        )
    } else {
        (viewport.top + b.0 - viewport.start, b.1)
    };
    selection.highlight_rows(frame, start, end);
}

fn underline_hover(app: &App, frame: &mut Frame) {
    let Some((row, col)) = app.hover else {
        return;
    };
    if !matches!(app.modal, Modal::None) || app.message_menu.is_some() {
        return;
    }
    let width = frame.width;
    let Some(line) = frame.lines.get_mut(row) else {
        return;
    };
    let Some(cols) = line.link_span_at(col).map(|link| link.cols.clone()) else {
        return;
    };
    let mut cells = terminal::cells(line, width);
    for (style, _) in cells.iter_mut().take(cols.end).skip(cols.start) {
        style.attributes.set(crate::style::Attribute::Underlined);
    }
    line.text = cells.iter().map(|(_, text)| text.as_str()).collect();
    line.spans = cells;
}

pub(crate) fn frontend_slot_lines(
    app: &App,
    name: crate::frontend_extensions::Slot,
) -> impl Iterator<Item = &str> {
    app.frontend_manifests()
        .iter()
        .flat_map(|manifest| &manifest.slots)
        .filter(move |slot| slot.name == name)
        .flat_map(|slot| slot.lines.iter().map(String::as_str))
}

pub(crate) fn fill_frontend_app_bottom(app: &App, rows: &mut [Line], width: usize) {
    for (row, text) in rows.iter_mut().zip(frontend_slot_lines(
        app,
        crate::frontend_extensions::Slot::AppBottom,
    )) {
        *row = chrome::body(text, chrome::TEXT, 3, width);
    }
}

pub(crate) fn clipboard_notice(app: &App, width: usize) -> Line {
    let Some((label, error)) = &app.clipboard_notice else {
        return chrome::empty(width);
    };
    chrome::body(
        &terminal::safe(label),
        if *error {
            chrome::ERROR
        } else {
            chrome::PLACEHOLDER
        },
        crate::atelier::TEXT_COLUMN,
        width,
    )
}

pub(crate) fn highlight_clipboard(
    line: &mut Line,
    ranges: Vec<std::ops::Range<usize>>,
    inset: usize,
    width: usize,
) {
    if ranges.is_empty() {
        return;
    }
    let mut cells = terminal::cells(line, width);
    for range in ranges {
        for (style, _) in cells
            .iter_mut()
            .take(inset.saturating_add(range.end))
            .skip(inset.saturating_add(range.start))
        {
            style.foreground_color = Some(chrome::INFO);
        }
    }
    line.spans = cells;
}

pub(crate) fn highlight_draft_selection(
    line: &mut Line,
    selection: Option<std::ops::Range<usize>>,
    text: &str,
    inset: usize,
    width: usize,
) {
    let Some(selection) = selection else { return };
    let start = inset.saturating_add(selection.start);
    let end = inset.saturating_add(selection.end.min(terminal::cell_width(text)));
    if start >= end {
        return;
    }
    let mut cells = terminal::cells(line, width);
    for (style, _) in cells.iter_mut().take(end).skip(start) {
        style.foreground_color = Some(crate::dialog::FOCUSED_TEXT);
        style.background_color = Some(crate::dialog::FOCUSED);
    }
    line.spans = cells;
}

pub(crate) fn hotspots(app: &App, size: (usize, usize)) -> Vec<crate::atelier::Hotspot> {
    if !matches!(app.modal, Modal::None) {
        return Vec::new();
    }
    if app.id.is_none() && !app.has_local_submissions() && size.1 >= 10 {
        return crate::home::frame(app, size, &[]).1;
    }
    if size.1 < 14 {
        return Vec::new();
    }
    session_screen(app, size, VERSION, None, 0).1
}

pub(crate) fn frame(app: &App, size: (usize, usize)) -> Frame {
    let now = std::time::Instant::now();
    app.page_spots.borrow_mut().clear();
    let mut frame = if let Modal::Image(preview) = &app.modal {
        crate::image_view::preview_frame(app, preview, size)
    } else if let Modal::Files(files) = &app.modal {
        crate::files::frame(app, files, size)
    } else if let Modal::Undo(state) = &app.modal {
        crate::undo::frame(state, size)
    } else if let Modal::Answer(explore) = &app.modal {
        crate::answer::frame(app, explore, size)
    } else {
        workspace_frame(app, size)
    };
    crate::image_view::resolve(app, &mut frame);
    let reconnect = app.reconnect_overlay_age(now);
    if let Some(age) = reconnect {
        frame = reconnecting_frame(size, age.as_millis(), app.settings.animations());
    }
    if reconnect.is_none() {
        if let Some(selection) = app
            .text_selection
            .as_ref()
            .filter(|selection| selection.chrome)
        {
            selection.highlight(&mut frame);
        }
        crate::message_menu::overlay(app, &mut frame, size);
        if !modal_overlay_open(app) || app.history.diff.is_some() {
            crate::actions::present_toast(app.actions.toast.as_ref(), &mut frame, size);
        }
    }
    if let Some(hint) = app.quit_hint(now) {
        crate::actions::overlay_toast(
            &mut frame,
            size,
            crate::actions::Variant::Warning,
            None,
            hint,
        );
    }
    if reconnect.is_none()
        && let Some(page) = &app.more_tools
    {
        crate::tool_page::popup(app, page, &mut frame);
    }
    if crate::system::mode(app) == "light" {
        crate::theme::apply_light(&mut frame, crate::history::theme(app));
    } else {
        crate::theme::apply(&mut frame, crate::history::theme(app));
    }
    crate::theme::accent(
        &mut frame,
        app.settings.accent(),
        crate::history::theme(app),
        crate::system::mode(app) == "light",
    );
    if reconnect.is_none() {
        if let Some(selection) = app
            .text_selection
            .as_ref()
            .filter(|selection| !selection.chrome)
        {
            selection.highlight(&mut frame);
            highlight_transcript(app, size, selection, &mut frame);
        }
        underline_hover(app, &mut frame);
    }
    frame
}

/// The message waiting to steer the running turn, which the Board shows nowhere else.
fn steering_notice(app: &App) -> Option<String> {
    app.transcript
        .pending
        .iter()
        .rev()
        .filter(|item| {
            field(item, "type") == Some("user")
                && field(item, "delivery") == Some("steer")
                && !field(item, "id").is_some_and(|id| id.starts_with("msg_goal_"))
        })
        .find_map(|item| field(&item["data"], "text"))
        .map(|text| {
            let line = terminal::safe(text).replace('\n', " ");
            let state = if app.transcript.waiting_for_space() {
                "Waiting: the disk is full"
            } else if app.transcript.running {
                "Steering the running turn"
            } else {
                "Waiting to be sent"
            };
            format!("{state} · {line}")
        })
}

fn modal_overlay_open(app: &App) -> bool {
    let modal = match &app.modal {
        Modal::None | Modal::Mcp(_) => false,
        Modal::Workspaces(state) => state.overlay_open(),
        Modal::Tool(page) => page.popup(),
        Modal::Service(dialog) => !matches!(
            dialog.as_ref(),
            crate::services::Dialog::Settings { .. }
                | crate::services::Dialog::Status(_)
                | crate::services::Dialog::Debug { .. }
        ),
        _ => true,
    };
    modal
        || crate::history::engaged(app)
        || crate::actions::engaged(app)
        || crate::drafting::overlay_open(app)
        || crate::navigate::engaged(app)
        || crate::skills::dialog_open(app)
        || crate::composer::project_confirmation(app).is_some()
}

fn approval_mode(value: Option<&str>) -> Option<(&'static str, crate::style::Color)> {
    let mode = match value? {
        "manual" => ("Manual", chrome::SUCCESS),
        "approve_for_me" => ("Approve for me", chrome::INFO),
        "auto" => ("Auto", chrome::WARNING),
        _ => return None,
    };
    Some(mode)
}

fn approval_dialog(
    app: &App,
    selected: usize,
    size: (usize, usize),
) -> crate::dialog::CompactPanel {
    let state = app.approval();
    let mut options = [
        ("permissions", "Permissions"),
        ("guardrails", "Guardrails"),
        ("answers", "Answers"),
    ]
    .into_iter()
    .map(|(key, title)| {
        let local = approval_mode(field(state, key));
        let effective = approval_mode(field(&state["effective"], key));
        let inherited = effective.and_then(|_| field(&state["effective"]["inherited"], key));
        let (mode, ink) = effective
            .or(local)
            .unwrap_or(("unknown", chrome::PLACEHOLDER));
        let default = approval_mode(field(&app.autonomy_defaults, key));
        crate::dialog::CompactOption {
            title: title.into(),
            description: default.map(|(mode, _)| format!("Default: {mode}")),
            value: Some((
                if inherited.is_some() {
                    format!("{mode} · inherited")
                } else {
                    mode.into()
                },
                ink,
            )),
            detail: inherited.map(|source| {
                format!(
                    "Inherited from {source} · this Session: {}",
                    local.map_or("unknown", |(mode, _)| mode),
                )
            }),
        }
    })
    .collect::<Vec<_>>();
    let execution_full = chrome::execution_mode(state) == "full_access";
    options.push(crate::dialog::CompactOption {
        title: "Execution".into(),
        description: Some("Default: Sandboxed".into()),
        value: Some((
            chrome::execution_label(state).into(),
            if execution_full {
                chrome::WARNING
            } else {
                chrome::SUCCESS
            },
        )),
        detail: None,
    });
    let key = |action: &str| app.keymap.display(action);
    let shortcuts = |actions: &[(&str, &str)]| {
        actions
            .iter()
            .filter_map(|(action, label)| {
                let binding = key(action);
                (!binding.is_empty()).then(|| format!("{binding} {label}"))
            })
            .collect::<Vec<_>>()
            .join(" · ")
    };
    let previous = key("dialog.autonomous.mode_previous");
    let next = key("dialog.autonomous.mode_next");
    let cycle = [previous, next]
        .into_iter()
        .filter(|key| !key.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    let select = if cycle.is_empty() {
        "↑/↓ select".into()
    } else {
        format!("↑/↓ select · {cycle} cycle")
    };
    let footer = [
        select,
        shortcuts(&[
            ("dialog.autonomous.all_manual", "all Manual"),
            ("dialog.autonomous.all_auto", "all Auto"),
        ]),
        shortcuts(&[
            ("dialog.autonomous.default_save", "save as default"),
            ("dialog.autonomous.default_reset", "reset default"),
        ]),
    ]
    .into_iter()
    .filter(|line| !line.is_empty())
    .collect::<Vec<_>>();
    let title = if app.approval_pending() {
        "Autonomous · Approval pending"
    } else {
        "Autonomous"
    };
    crate::dialog::compact_panel(title, &options, selected, "", &footer, size)
}

fn help_options(app: &App, cols: usize) -> Vec<crate::dialog::CompactOption> {
    let keys = &app.keymap;
    let interrupt = keys.display("session_interrupt");
    let rows = [
        vec![
            ("enter".to_owned(), "send/steer"),
            ("⌃q".to_owned(), "queue"),
            ("⌃j".to_owned(), "new line"),
        ],
        vec![
            (
                [
                    keys.display("messages_page_up"),
                    keys.display("messages_page_down"),
                ]
                .into_iter()
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join(" / "),
                "scroll",
            ),
            ("⌃r".to_owned(), "refresh"),
        ],
        vec![
            (keys.display("session_list"), "Sessions"),
            (keys.display("session_new"), "new Session"),
        ],
        vec![
            (keys.led("⌃x r"), "decision requests"),
            (keys.display("session_queued_prompts"), "pending inputs"),
        ],
        vec![
            (keys.display("prompt_steer"), "steer"),
            (
                if interrupt.is_empty() {
                    interrupt
                } else {
                    format!("{interrupt} then ⌃g")
                },
                "interrupt",
            ),
        ],
        vec![
            (keys.display("model_list"), "switch model"),
            (keys.display("variant_cycle"), "cycle variant"),
            (keys.display("command_list"), "commands"),
        ],
        vec![("/sandbox".to_owned(), "toggle this Session family")],
        vec![(
            "/sandbox members full_access|sandboxed".to_owned(),
            "local Master only",
        )],
        vec![
            (
                crate::keymap::footer(app, crate::palette::Command::Exit, ""),
                "quit",
            ),
            ("/retry-send".to_owned(), "retry unresolved send"),
            ("/discard-send".to_owned(), "restore unresolved draft"),
        ],
    ];
    let rows = rows.into_iter().map(|row| {
        row.into_iter()
            .filter(|(binding, _)| !binding.is_empty())
            .map(|(binding, label)| format!("{binding} {label}"))
            .collect::<Vec<_>>()
            .join("  ·  ")
    });
    rows.flat_map(|line| {
        if terminal::cell_width(&line) <= cols {
            vec![line]
        } else {
            crate::rail::words(&line, cols)
        }
    })
    .map(crate::dialog::CompactOption::from)
    .collect()
}

fn text_dialog(
    app: &App,
    size: (usize, usize),
    scroll: usize,
) -> (crate::dialog::CompactPanel, usize) {
    let (_, _, width, _) = crate::dialog::compact_geometry(size);
    let cols = width.saturating_sub(10);
    let (title, options, footer) = match &app.modal {
        Modal::MemberExecution { rows, .. } => {
            let options = match rows {
                None => vec![crate::dialog::CompactOption::from(
                    "Updating members…".to_owned(),
                )],
                Some(rows) => rows
                    .iter()
                    .flat_map(|line| crate::rail::words(&terminal::safe(line), cols))
                    .map(crate::dialog::CompactOption::from)
                    .collect(),
            };
            ("Project member execution", options, "↑↓ scroll · Esc close")
        }
        _ => (
            "Keyboard shortcuts",
            help_options(app, cols),
            "Enter edit shortcuts · Esc close · Ctrl+C quit",
        ),
    };
    let show = |options| {
        crate::dialog::compact_panel(title, options, usize::MAX, "", &[footer.into()], size)
    };
    let initial = show(&options[..]);
    let limit = options.len().saturating_sub(initial.options.len().max(1));
    let scroll = scroll.min(limit);
    let mut panel = if scroll == 0 {
        initial
    } else {
        show(&options[scroll..])
    };
    panel.options.clear();
    (panel, limit)
}

pub(crate) fn text_dialog_scroll_limit(app: &App, size: (usize, usize)) -> usize {
    text_dialog(app, size, 0).1
}

fn inbox_nav(size: (usize, usize)) -> usize {
    if size.0 >= 100 && size.1 >= 20 { 26 } else { 0 }
}

fn inbox_panel(app: &App, selected: usize, size: (usize, usize)) -> crate::dialog::CompactPanel {
    use crate::alerts::Status;
    use crate::chrome::{ACTIVE, BORDER, INFO, RAISED, SUBDUED, SUCCESS, TEXT, WARNING};
    let (x, y, width, height) = crate::dialog::page_geometry(size);
    let nav = inbox_nav(size);
    let mut canvas = crate::projects::Canvas::filled((width, height), crate::dialog::PANEL);
    let header = usize::from(height >= 10);
    let left = nav + if width >= 36 { 3 } else { 1 };
    let end = width.saturating_sub(3);
    if nav > 0 {
        for line in 0..height {
            canvas.band(0, line, nav, chrome::CHROME);
            canvas.text(nav - 1, line, nav, "│", BORDER, false);
        }
        canvas.text(2, header, nav - 1, "ACCESS & NAVIGATION", INFO, true);
        canvas.band(1, header + 2, nav - 3, RAISED);
        canvas.text(1, header + 2, nav - 1, "▌ Notifications inbox", INFO, true);
        canvas.text(
            2,
            header + 4,
            nav - 1,
            "h  Decision history",
            SUBDUED,
            false,
        );
        canvas.text(2, header + 5, nav - 1, "s  Settings", SUBDUED, false);
    }
    canvas.text(
        left,
        header,
        end.saturating_sub(5),
        "Notifications inbox",
        TEXT,
        true,
    );
    canvas.text(width.saturating_sub(7), header, end, "esc", SUBDUED, false);
    let mut top = header + 1;
    if height >= 6 {
        let mut col = left;
        for action in [" a Mark all read ", " s Notification settings "] {
            let len = terminal::cell_width(action);
            if col > left && col + len > end {
                top += 1;
                col = left;
            }
            canvas.band(col, top, len.min(end.saturating_sub(col)), RAISED);
            canvas.text(col, top, end, action, INFO, true);
            col += len + 1;
        }
        top += 1;
    }
    if app.online
        && let Some(reason) = &app.forms_error
    {
        canvas.text(
            left,
            top,
            end,
            &format!("Location Forms: {}", terminal::safe(reason)),
            WARNING,
            false,
        );
        top += 1;
    }
    if height >= 12 {
        top += 1;
    }
    let mut bottom = height;
    if height >= 9 {
        bottom -= 1;
        canvas.text(
            left,
            bottom,
            end,
            "↑↓ select · Enter open · d dismiss · h history · Ctrl+R refresh · Esc close",
            SUBDUED,
            false,
        );
    }
    let rows = app.alert_rows();
    if rows.is_empty() {
        let empty = if !app.fresh {
            "Waiting for current request state"
        } else if !app.forms_fresh {
            "Location Forms are not current"
        } else {
            "No pending requests"
        };
        canvas.text(left, top, end, empty, SUBDUED, false);
    }
    let room = bottom.saturating_sub(top);
    let heading = usize::from(room >= 2);
    let depth = if room >= 3 { 2 } else { 1 };
    let selected = selected.min(rows.len().saturating_sub(1));
    let mut first = selected;
    let mut used = depth + heading;
    while first > 0 {
        let cost =
            depth + usize::from(rows[first - 1].alert.asker != rows[first].alert.asker) * heading;
        if used + cost > room {
            break;
        }
        used += cost;
        first -= 1;
    }
    let now = crate::session::epoch_millis();
    let mut options = Vec::new();
    for (index, row) in rows.iter().enumerate().skip(first) {
        let start =
            heading > 0 && (index == first || rows[index - 1].alert.asker != row.alert.asker);
        if top + depth + usize::from(start) > bottom {
            break;
        }
        if start {
            canvas.text(left, top, end, &terminal::safe(&row.alert.who), INFO, true);
            top += 1;
        }
        let active = selected == index;
        for line in top..top + depth {
            options.push((line, index));
            if active {
                canvas.band(left - 1, line, end.saturating_sub(left - 1), RAISED);
                canvas.text(left - 1, line, end, "▌", ACTIVE, true);
            }
        }
        if depth == 2 {
            canvas.text(
                left + 3,
                top,
                end.saturating_sub(2),
                &terminal::safe(&row.alert.title),
                TEXT,
                active,
            );
            canvas.text(end.saturating_sub(2), top, end, "›", SUBDUED, false);
        }
        let line = top + depth - 1;
        if !row.read {
            canvas.text(left + 1, line, end, "●", SUCCESS, true);
        }
        let state = match row.status {
            Status::Pending => row.alert.created.map_or_else(
                || "wait not reported".to_owned(),
                |created| {
                    format!(
                        "asked {}",
                        crate::projects::age_label(now.saturating_sub(created))
                    )
                },
            ),
            Status::Resolved => "resolved".to_owned(),
            Status::Elsewhere => "open its Session".to_owned(),
        };
        let preview = row
            .alert
            .preview
            .as_deref()
            .or_else(|| (depth == 1).then_some(row.alert.title.as_str()));
        let detail = match preview {
            Some(text) => format!("{state} · {}", terminal::safe(text)),
            None => state,
        };
        canvas.text(
            left + 3,
            line,
            end,
            &terminal::trim_cells(&detail, end.saturating_sub(left + 3)),
            SUBDUED,
            false,
        );
        top += depth;
    }
    crate::dialog::CompactPanel {
        panel: crate::dialog::Panel {
            x,
            y,
            width,
            lines: canvas.frame(None).lines,
            cursor: None,
        },
        options,
        close_row: header,
    }
}

fn legacy_dialog(app: &App, size: (usize, usize)) -> Option<crate::dialog::CompactPanel> {
    let (title, rows, selected, empty, footer): (&str, Vec<String>, usize, &str, &str) = match app
        .modal
    {
        Modal::Approval(selected) => return Some(approval_dialog(app, selected, size)),
        Modal::Decision => return Some(crate::review_dialog::layout(app, size).dialog),
        Modal::Help | Modal::MemberExecution { .. } => {
            return Some(text_dialog(app, size, app.text_dialog_scroll).0);
        }
        Modal::Attachments(selected) => (
            "Export attachment",
            crate::attachment::list(&app.transcript.messages)
                .into_iter()
                .map(|(name, _)| name)
                .collect(),
            selected,
            "No Session attachments",
            "↑↓ select · Space preview · Enter export · Esc back",
        ),
        Modal::AttachmentLoading(_) => (
            "Export attachment",
            Vec::new(),
            usize::MAX,
            "Reading attachment…",
            "Esc cancel",
        ),
        Modal::Terminals(selected) => (
            "Terminals",
            app.terminals
                .iter()
                .map(|t| {
                    format!(
                        "{} · {}",
                        field(t, "title").unwrap_or_default(),
                        field(t, "status").unwrap_or_default()
                    )
                })
                .collect(),
            selected,
            "No Session terminals",
            "↑↓ select · Enter inspect · r refresh · Esc back",
        ),
        Modal::Shells(selected) => (
            match (app.shell_filter, app.shell_coverage) {
                (crate::shell::Filter::Running, _) => "Shells · running",
                (crate::shell::Filter::Ended, _) => "Shells · ended",
                (_, crate::shell::Coverage::Partial) => "Shells · list is partial",
                (_, crate::shell::Coverage::History) => "Shells · older commands not shown",
                (_, crate::shell::Coverage::Unread) => "Shells · not reported",
                (_, crate::shell::Coverage::Complete) => "Shells",
            },
            app.shells
                .iter()
                .filter(|shell| app.shell_filter.shows(shell))
                .map(|s| {
                    s.row(
                        app.presentation_time(),
                        crate::dialog::compact_geometry(size)
                            .2
                            .saturating_sub(crate::dialog::INSET_RIGHT + 7),
                    )
                })
                .collect(),
            selected,
            if app.shell_notice.is_empty() {
                if app.shell_coverage == crate::shell::Coverage::Complete {
                    "No shell commands"
                } else {
                    "Commands not reported"
                }
            } else {
                &app.shell_notice
            },
            "↑↓ select · Enter view output · Esc back",
        ),
        Modal::Changes {
            selected,
            detail: None,
        } => (
            if app.changes_status.is_empty() {
                "Captured changes"
            } else {
                &app.changes_status
            },
            app.changes
                .iter()
                .map(|group| {
                    format!(
                        "{}  +{} -{}",
                        field(group, "path").unwrap_or("?"),
                        group["additions"],
                        group["deletions"]
                    )
                })
                .collect(),
            selected,
            "No captured changes",
            "↑↓ navigate · Enter view diff · Ctrl+R retry · Esc back",
        ),
        Modal::DecisionHistory(selected) => {
            return Some(crate::decision_history::panel(
                &app.decision_history,
                selected,
                size,
            ));
        }
        Modal::Decisions(selected) => return Some(inbox_panel(app, selected, size)),
        Modal::Pending(_) => {
            let selected = app
                .pending_target
                .as_deref()
                .and_then(|id| {
                    app.transcript
                        .pending
                        .iter()
                        .position(|item| field(item, "id") == Some(id))
                })
                .unwrap_or(usize::MAX);
            let editable = app
                .transcript
                .pending
                .get(selected)
                .is_some_and(crate::transcript::pending_editable);
            (
                "Pending messages",
                app.transcript
                    .pending
                    .iter()
                    .map(|item| {
                        let state = field(item, "delivery").unwrap_or("pending");
                        let text = if field(item, "id")
                            .is_some_and(|id| id.starts_with("msg_goal_"))
                        {
                            if item["data"]["metadata"]["autonomy"]["restart"] == true
                                || field(&item["data"], "description") == Some("Goal · restart")
                            {
                                "Goal · resumed after restart"
                            } else {
                                field(&item["data"], "description").unwrap_or("Goal · continuation")
                            }
                        } else {
                            field(&item["data"], "text").unwrap_or("Non-user input")
                        };
                        format!("{state} · {text}")
                    })
                    .collect(),
                selected,
                "No pending inputs",
                if editable {
                    "↑↓ · e edit · s send now · d withdraw · a add draft · Esc open composer"
                } else {
                    "↑↓ · s send now · d withdraw · a add draft · Esc open composer"
                },
            )
        }
        _ => return None,
    };
    let options: Vec<_> = rows
        .into_iter()
        .map(crate::dialog::CompactOption::from)
        .collect();
    let mut footer = vec![footer.to_owned()];
    if matches!(app.modal, Modal::Shells(_)) {
        footer.push(format!(
            "f show {} · x stop or remove · u undo · r retry",
            app.shell_filter.next().word()
        ));
    }
    if matches!(app.modal, Modal::Shells(_)) && !options.is_empty() && !app.shell_notice.is_empty()
    {
        footer.splice(0..0, crate::dialog::compact_notice(&app.shell_notice, size));
    }
    let mut compact = crate::dialog::compact_panel(title, &options, selected, empty, &footer, size);
    if matches!(app.modal, Modal::Pending(_)) {
        compact.panel = compact.panel.paged(size);
    }
    Some(compact)
}

pub(crate) fn legacy_dialog_geometry(
    app: &App,
    size: (usize, usize),
) -> Option<(usize, usize, usize, usize)> {
    let panel = legacy_dialog(app, size)?.panel;
    Some((panel.x, panel.y, panel.width, panel.lines.len()))
}

pub(crate) fn legacy_dialog_close_hit(
    app: &App,
    size: (usize, usize),
    row: usize,
    col: usize,
) -> bool {
    let Some(dialog) = legacy_dialog(app, size) else {
        return false;
    };
    let panel = dialog.panel;
    let right = if matches!(app.modal, Modal::Decision) && panel.width < 30 {
        1
    } else {
        4
    };
    let start = panel.x + panel.width.saturating_sub(right + 3);
    dialog.close_row < panel.lines.len()
        && row == panel.y + dialog.close_row
        && (start..(start + 3).min(panel.x + panel.width)).contains(&col)
}

pub(crate) fn legacy_dialog_index(
    app: &App,
    size: (usize, usize),
    row: usize,
    col: usize,
) -> Option<usize> {
    let dialog = legacy_dialog(app, size)?;
    let column = col.checked_sub(dialog.panel.x)?;
    if column >= dialog.panel.width
        || (matches!(app.modal, Modal::Decisions(_)) && column < inbox_nav(size))
    {
        return None;
    }
    let row = row.checked_sub(dialog.panel.y)?;
    dialog
        .options
        .into_iter()
        .find_map(|(visible, index)| (visible == row).then_some(index))
}

fn workspace_frame(app: &App, size: (usize, usize)) -> Frame {
    let palette = matches!(
        app.modal,
        Modal::Commands(_)
            | Modal::Agents(_)
            | Modal::Models { .. }
            | Modal::Mcp(_)
            | Modal::Service(_)
            | Modal::Chrome(_)
            | Modal::Keys(_)
            | Modal::Scrap
            | Modal::Shortcuts(_)
            | Modal::PendingEdit
            | Modal::Meeting
            | Modal::Voice
            | Modal::Interaction
            | Modal::SessionMemory(_)
            | Modal::Sessions(_)
            | Modal::DotThreads(_)
    );
    let docked = decision_dock(app, size).is_some();
    let compact = if docked {
        None
    } else {
        legacy_dialog(app, size)
    };
    let paged = matches!(app.modal, Modal::Decisions(_) | Modal::Pending(_));
    let page = page_name(app).filter(|_| {
        !matches!(app.modal, Modal::Tool(_))
            && (compact.is_none() || paged)
            && !docked
            && size.1 >= 8
    });
    let mut frame = match page {
        Some(name) => {
            let tick = crate::ink::step(app.presentation_time());
            crate::atelier::page(app, size, name, tick)
        }
        None => frame_for(
            app,
            if palette || compact.is_some() || docked {
                &Modal::None
            } else {
                &app.modal
            },
            size,
        ),
    };
    let place = |frame: &mut Frame, panel| {
        if page.is_some() {
            crate::dialog::sheet(frame, panel);
        } else {
            crate::dialog::overlay(frame, panel);
        }
    };
    crate::history::overlay(app, &mut frame, size);
    crate::actions::overlay(app, &mut frame, size);
    crate::drafting::overlay(app, &mut frame, size);
    crate::navigate::overlay(app, &mut frame, size);
    if let Some(panel) = crate::skills::panel_for(app, size) {
        place(&mut frame, panel);
    }
    if matches!(app.modal, Modal::None)
        && let Some(confirm) = crate::composer::project_confirmation(app)
    {
        confirm.overlay(&mut frame, size);
    }
    if let Some(compact) = compact {
        place(&mut frame, compact.panel);
    }
    if let Some(panel) = picker_panel(app, size) {
        place(&mut frame, panel);
        return frame;
    }
    match &app.modal {
        Modal::Update(confirm) => confirm.overlay(&mut frame, size),
        Modal::Mcp(state) => place(&mut frame, crate::mcp::panel(&app.mcp, state, size)),
        Modal::Service(dialog) => place(&mut frame, crate::services::panel(app, dialog, size)),
        Modal::SessionMemory(memory) => place(&mut frame, memory.panel(size)),
        Modal::Chrome(scroll) => {
            crate::dialog::overlay(&mut frame, crate::dialog::chrome_panel(*scroll, size))
        }
        Modal::Keys(state) => {
            let entries = crate::dialog::keys::entries(&app.keymap, app.id.is_some());
            crate::dialog::overlay(
                &mut frame,
                crate::dialog::keys::panel(state, &entries, size),
            );
        }
        Modal::Shortcuts(state) => {
            crate::dialog::overlay(&mut frame, crate::shortcuts::panel(app, state, size).panel)
        }
        Modal::Scrap => {
            let panel = match &app.scrap {
                Some(scrap) => scrap.panel(size),
                None => {
                    let directory = &app.location.directory;
                    let draft = app.settings.scrap_draft(directory);
                    crate::dialog::scrap::State::open(directory.clone(), &draft).panel(size)
                }
            };
            crate::dialog::overlay(&mut frame, panel);
        }
        Modal::PendingEdit => {
            if let Some(panel) = pending_edit_panel(app, size) {
                crate::dialog::overlay(&mut frame, panel);
            }
        }
        Modal::Voice => place(
            &mut frame,
            app.voice.panel(size, app.online, &app.capabilities),
        ),
        Modal::Interaction => place(&mut frame, crate::interaction::panel(app, size)),
        _ => {}
    }
    frame
}

fn pending_edit_panel(app: &App, size: (usize, usize)) -> Option<crate::dialog::Panel> {
    let draft = app.pending_edit.as_ref()?;
    let (x, y, width, height) = crate::dialog::compact_geometry(size);
    if width < 12 || height < 6 {
        return None;
    }
    let right = width.saturating_sub(crate::dialog::INSET_RIGHT + 1);
    let inner = right.saturating_sub(3).max(1);
    let blank = || crate::dialog::row(width, Vec::new());
    let mut lines = Vec::new();
    lines.push(blank());
    let esc = right.saturating_sub(3);
    let title = crate::dialog::truncate("Edit queued message", esc.saturating_sub(4));
    lines.push(crate::dialog::row(
        width,
        vec![
            (
                3,
                title,
                crate::dialog::style(crate::dialog::TEXT, crate::dialog::PANEL, true),
            ),
            (
                esc,
                "esc".into(),
                crate::dialog::style(crate::dialog::SUBDUED, crate::dialog::PANEL, false),
            ),
        ],
    ));
    lines.push(blank());
    let editor_top = lines.len();
    let reserved = 3 + usize::from(draft.feedback.is_some() || draft.submitting);
    let body_rows = height.saturating_sub(editor_top + reserved).max(1);
    let (editor_lines, (caret_col, caret_row)) = draft.editor.view(inner, body_rows);
    for raw in editor_lines {
        lines.push(crate::dialog::row(
            width,
            vec![(
                3,
                raw,
                crate::dialog::style(crate::dialog::TEXT, crate::dialog::PANEL, false),
            )],
        ));
    }
    while lines.len() + reserved < height {
        lines.push(blank());
    }
    if let Some(feedback) = &draft.feedback {
        lines.push(crate::dialog::row(
            width,
            vec![(
                3,
                crate::dialog::truncate(&terminal::safe(feedback), inner),
                crate::dialog::style(chrome::ERROR, crate::dialog::PANEL, false),
            )],
        ));
    } else if draft.submitting {
        lines.push(crate::dialog::row(
            width,
            vec![(
                3,
                crate::dialog::truncate("Saving queued message...", inner),
                crate::dialog::style(crate::dialog::INFO, crate::dialog::PANEL, false),
            )],
        ));
    }
    lines.push(blank());
    lines.push(crate::dialog::row(
        width,
        vec![(
            3,
            crate::dialog::truncate("Enter save · Shift+Enter newline · Esc cancel", inner),
            crate::dialog::style(crate::dialog::SUBDUED, crate::dialog::PANEL, false),
        )],
    ));
    lines.push(blank());
    lines.truncate(height);
    let cursor_row = editor_top + caret_row;
    let cursor = (!draft.submitting && cursor_row < lines.len())
        .then_some((x + 3 + caret_col.min(inner), y + cursor_row));
    Some(crate::dialog::Panel {
        x,
        y,
        width,
        lines,
        cursor,
    })
}

/// The management page a sheet belongs to: it replaces the Session behind it with the page
/// chrome. Pickers and decisions keep the Session behind them.
fn page_name(app: &App) -> Option<&'static str> {
    use crate::services::Dialog;
    Some(match &app.modal {
        Modal::Meeting if app.meeting.home() => "Meetings",
        Modal::Mcp(_) => "MCP",
        Modal::SessionMemory(_) => "Memory",
        Modal::Service(dialog) => match dialog.as_ref() {
            Dialog::Settings { .. } => "Settings",
            Dialog::Status(_) | Dialog::Debug { .. } => "System",
            Dialog::Monitor(_) => return None,
            Dialog::States(_) | Dialog::Examples(_) => "Component states",
            Dialog::Plugins(_) => "Plugins",
            Dialog::Dots(_) => "Dots",
            Dialog::Connect(_) => "Providers",
            Dialog::Pair(_) => "Remote",
            Dialog::Account(_) => "Remote",
            Dialog::Controls(_) => "Settings",
            Dialog::Manage(manage) => match manage.view {
                crate::manage::View::Overview => "System",
                crate::manage::View::Machines => "Machines",
            },
            Dialog::IsolatedBrowser(_) => "Browser",
        },
        Modal::Tool(page) if !page.popup() => page.heading(),
        Modal::Sessions(_) => "Session library",
        Modal::Decisions(_) => "Notifications inbox",
        Modal::Pending(_) => "Pending messages",
        Modal::None if crate::history::timeline_open(app) => "Prompt map",
        Modal::None if crate::skills::dialog_open(app) => "Skills",
        _ => return None,
    })
}

pub(crate) fn picker_panel(app: &App, size: (usize, usize)) -> Option<crate::dialog::Panel> {
    match &app.modal {
        Modal::Commands(select) => Some(commands_panel(app, select, size)),
        Modal::Agents(select) => Some(agents_panel(app, select, size)),
        Modal::Models { .. } => crate::model::panel(app, size),
        Modal::Sessions(select) => Some(crate::switcher::panel(app, select, size)),
        Modal::DotThreads(select) => Some(crate::dot_thread::list_panel(app, select, size)),
        Modal::Meeting => Some(crate::meeting::panel(app, size)),
        _ => None,
    }
}

fn reconnecting_frame((width, height): (usize, usize), elapsed_ms: u128, animated: bool) -> Frame {
    const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    let symbol = if animated {
        SPINNER[(elapsed_ms / u128::from(crate::ink::STEP_MS) % SPINNER.len() as u128) as usize]
    } else {
        "⋯"
    };
    let label = format!("{symbol} Waiting for background service...");
    let left = width.saturating_sub(label.chars().count()) / 2;
    let mut lines = vec![Line::new("", Ink::Normal); height];
    if let Some(line) = lines.get_mut(height.saturating_sub(1) / 2) {
        *line = Line::new(format!("{}{label}", " ".repeat(left)), Ink::Subdued);
    }
    if height >= 12 {
        let middle = height.saturating_sub(1) / 2;
        for (row, text, ink) in [
            (middle - 3, "Connection interrupted", Ink::Primary),
            (
                middle - 2,
                "Your draft is saved. Checking the last confirmed action.",
                Ink::Normal,
            ),
            (
                middle + 2,
                "Reconnecting automatically · Ctrl+C quits",
                Ink::Subdued,
            ),
        ] {
            let left = width.saturating_sub(text.chars().count()) / 2;
            lines[row] = Line::new(format!("{}{text}", " ".repeat(left)), ink);
        }
    }
    Frame {
        width,
        lines,
        cursor: None,
    }
}

#[test]
fn reconnecting_frame_centers_the_bun_label_and_obeys_motion() {
    let static_frame = reconnecting_frame((62, 9), 500, false);
    assert_eq!(
        static_frame.lines[4].text,
        "             ⋯ Waiting for background service..."
    );
    assert_eq!(static_frame.lines[4].ink, Ink::Subdued);
    assert_eq!(
        static_frame
            .lines
            .iter()
            .filter(|line| !line.text.is_empty())
            .count(),
        1
    );
    assert_eq!(static_frame.cursor, None);
    let moving_frame = reconnecting_frame((62, 9), 500, true);
    assert!(moving_frame.lines[4].text.trim_start().starts_with("⠹ "));
    assert!(reconnecting_frame((0, 0), 0, true).lines.is_empty());
}

pub(crate) fn commands_panel(
    app: &App,
    select: &crate::dialog::Select,
    size: (usize, usize),
) -> crate::dialog::Panel {
    let (options, _) = crate::palette::options(app);
    let view = crate::dialog::View::new(&options, &select.filter.text());
    crate::dialog::select_panel(
        "Commands",
        select,
        &options,
        &view,
        size,
        crate::dialog::Layout::Palette,
    )
}

pub(crate) fn agents_panel(
    app: &App,
    select: &crate::dialog::Select,
    size: (usize, usize),
) -> crate::dialog::Panel {
    let options = app.agent_options();
    let view = crate::dialog::View::new(&options, &select.filter.text());
    crate::dialog::select_panel(
        "Select agent",
        select,
        &options,
        &view,
        size,
        crate::dialog::Layout::Dialog,
    )
}

fn frontend_route_frame(
    route: &crate::frontend_extensions::Route,
    (width, height): (usize, usize),
) -> Frame {
    let mut lines = Vec::new();
    if height >= 2 {
        lines.push(chrome::body(&route.title, chrome::TEXT, 3, width));
        lines.extend(
            route
                .lines
                .iter()
                .take(height - 2)
                .map(|text| chrome::body(text, chrome::TEXT, 3, width)),
        );
        lines.resize_with(height - 1, || chrome::empty(width));
    }
    if height > 0 {
        lines.push(chrome::body("Esc  back", chrome::SUBDUED, 0, width));
    }
    Frame {
        width,
        lines,
        cursor: None,
    }
}

#[test]
fn frontend_route_preserves_the_close_hint_when_the_body_is_clipped() {
    let route = crate::frontend_extensions::Route {
        name: "guide".into(),
        title: "Guide".into(),
        lines: vec!["First line".into(), "Second line".into()],
    };
    let view = frontend_route_frame(&route, (40, 3));
    assert_eq!(view.lines.len(), 3);
    assert!(view.lines[0].text.contains("Guide"));
    assert!(view.lines[1].text.contains("First line"));
    assert!(view.lines[2].text.contains("Esc"));
    assert!(view.cursor.is_none());

    assert!(frontend_route_frame(&route, (40, 0)).lines.is_empty());
    assert!(
        frontend_route_frame(&route, (40, 1)).lines[0]
            .text
            .contains("Esc")
    );
}

fn frame_for(app: &App, modal: &Modal, size: (usize, usize)) -> Frame {
    let now = app.presentation_time();
    let tick = if app.settings.animations() {
        crate::ink::step(now)
    } else {
        0
    };
    match modal {
        Modal::Projects(state) => {
            let home = std::env::var("HOME").unwrap_or_default();
            let skip = crate::projects::PAGE_SKIP;
            let body = crate::atelier::page_body(size, skip);
            let body = state.render(body, now, &home, tick);
            return crate::atelier::page_frame(app, size, "Projects", tick, body, skip);
        }
        Modal::Swarm(page) => {
            let body = crate::swarm::render(app, page, crate::atelier::page_body(size, 0), now);
            let title = if page.is_office() { "Office" } else { "Team" };
            let page_tick = if page.is_office() && !app.office_animates() {
                0
            } else {
                tick
            };
            return crate::atelier::page_frame(app, size, title, page_tick, body, 0);
        }
        Modal::Tool(page) if page.popup() => {
            let mut frame = frame_for(app, &Modal::None, size);
            crate::tool_page::popup(app, page, &mut frame);
            return frame;
        }
        Modal::Tool(page) => return crate::tool_page::frame(app, page, size, tick),
        Modal::Operations(page) => {
            let body = crate::operations::render(
                page,
                &app.operations,
                crate::atelier::page_body(size, 0),
                now,
            );
            return crate::atelier::page_frame(app, size, page.heading(), tick, body, 0);
        }
        Modal::Workspaces(state) => {
            let home = std::env::var("HOME").ok();
            let body = state.render_with_keys(
                crate::atelier::page_body(size, 0),
                now,
                &app.location.directory,
                home.as_deref(),
                &app.keymap,
                tick,
            );
            return crate::atelier::page_frame(app, size, "Workspaces", tick, body, 0);
        }
        _ => {}
    }
    if matches!(modal, Modal::None) && app.dot_thread.is_some() {
        return crate::dot_thread::frame(app, size);
    }
    if matches!(modal, Modal::None)
        && !crate::actions::engaged(app)
        && let Some(route) = app.frontend_route()
    {
        return frontend_route_frame(route, size);
    }
    let (width, height, inset) = dimensions(size);
    let mut lines = Vec::new();
    let mut cursor = None;
    if height == 0 || size.0 == 0 {
        return Frame {
            width: size.0,
            lines,
            cursor,
        };
    }
    let title = field(&app.transcript.info, "title").unwrap_or(if app.id.is_some() {
        "Session"
    } else {
        "New Session"
    });
    let state = if !app.online {
        "Disconnected"
    } else if !app.fresh {
        "Synchronizing"
    } else if app.transcript.running {
        "Running"
    } else {
        "Ready"
    };
    if app.id.is_none()
        && matches!(modal, Modal::None)
        && height >= 10
        && !app.has_local_submissions()
    {
        let entries = if app.slash.is_some() {
            crate::slash::catalog(app)
        } else {
            Vec::new()
        };
        return crate::home::frame(app, (size.0, height), &entries).0;
    }
    if matches!(modal, Modal::None) && height >= 14 {
        let home = std::env::var("HOME").ok();
        return session_frame(app, size, VERSION, home.as_deref(), tick);
    }
    let selected = app
        .preferred_models
        .get(&app.id)
        .unwrap_or(&app.session_info()["model"]);
    let model = field(selected, "id");
    let profile = field(selected, "profile");
    let review = review_count_label(app);
    let mut header = if review.is_some() {
        format!("{state}{} · YCoding {VERSION}", review.unwrap_or_default())
    } else {
        format!("YCoding {VERSION} · {state}")
    };
    if let Some(model) = model {
        header.push_str(&format!(" · {model}"));
    }
    if let Some(profile) = profile {
        header.push_str(&format!(" · {profile}"));
    }
    lines.push(Line::new(header, Ink::Chrome));
    if height >= 2 {
        let status = if app.leader.is_some() {
            "Ctrl+X then: l Sessions · n New · q Pending · r Decisions · d Steer · ? Help".into()
        } else if app.paging {
            "Loading older messages".into()
        } else {
            format!("{title} · {}", app.notice)
        };
        lines.push(Line::new(
            status,
            if app.danger {
                Ink::Warning
            } else {
                Ink::Subdued
            },
        ));
    }
    let body = height.saturating_sub(lines.len() + 1);
    match modal {
        Modal::Usage(usage) => {
            let skip = crate::usage::PAGE_SKIP;
            let body = crate::atelier::page_body(size, skip);
            let body = usage.frame(body, now as f64, &app.keymap);
            return crate::atelier::page_frame(app, size, "Usage", tick, body, skip);
        }
        Modal::Context(page) => {
            let diagnostics = app.diagnostics.as_ref().unwrap_or(&Value::Null);
            let info = &app.transcript.info;
            let model = if diagnostics["model"].is_object() {
                &diagnostics["model"]
            } else {
                &info["model"]
            };
            let number = |value: &Value| -> String {
                let Some(value) = value.as_u64() else {
                    return "—".into();
                };
                let digits = value.to_string();
                let mut text = String::new();
                for (index, ch) in digits.chars().enumerate() {
                    if index > 0 && (digits.len() - index) % 3 == 0 {
                        text.push(',');
                    }
                    text.push(ch);
                }
                text
            };
            let text = |value: &Value| value.as_str().map_or("—".to_owned(), terminal::safe);
            let mut rows = vec![
                format!("Session                 {}", text(&info["title"])),
                format!(
                    "{}Messages                {}",
                    if app.transcript.before.is_some() {
                        "Loaded "
                    } else {
                        ""
                    },
                    app.transcript.messages.len()
                ),
                format!(
                    "Provider                {}",
                    field(model, "providerID").unwrap_or_default()
                ),
                format!(
                    "Model                   {}{}{}",
                    text(&model["id"]),
                    model["profile"]
                        .as_str()
                        .map_or(String::new(), |value| format!(
                            " ({})",
                            terminal::safe(value)
                        )),
                    model["variant"]
                        .as_str()
                        .map_or(String::new(), |value| format!("#{}", terminal::safe(value)))
                ),
                format!(
                    "Context limit           {}",
                    number(&diagnostics["context"]["limit"])
                ),
                format!(
                    "Total tokens            {}{}",
                    context_estimate_prefix(diagnostics),
                    number(&diagnostics["context"]["total"])
                ),
                format!(
                    "Usage                   {}",
                    diagnostics["context"]["percent"]
                        .as_f64()
                        .map_or("—".into(), |n| format!(
                            "{}{n}%",
                            context_estimate_prefix(diagnostics)
                        ))
                ),
            ];
            for (label, key, reported) in [
                ("Step input", "uncachedInput", None),
                ("Step output", "output", None),
                ("Step reasoning", "reasoning", None),
                ("Step cache read", "cacheRead", Some("readReported")),
                ("Step cache write", "cacheWrite", Some("writeReported")),
            ] {
                let value = if reported.is_none_or(|field| diagnostics["cache"][field] == true) {
                    &diagnostics["tokens"][key]
                } else {
                    &Value::Null
                };
                let value = if reported.is_some() && value.as_u64().is_none() {
                    "not reported".to_owned()
                } else {
                    number(value)
                };
                rows.push(format!("{label:23} {value}"));
            }
            for kind in ["user", "assistant"] {
                let count = app
                    .transcript
                    .messages
                    .iter()
                    .filter(|message| message["type"] == kind)
                    .count();
                let label = match (kind, app.transcript.before.is_some()) {
                    ("user", false) => "User messages",
                    ("user", true) => "Loaded user messages",
                    (_, false) => "Assistant messages",
                    (_, true) => "Loaded assistant messages",
                };
                rows.push(format!("{label:23} {count}"));
            }
            let summary = app.usage_summary();
            let label = summary.and_then(crate::rail::usage_scope).map_or_else(
                || "Estimated total cost".to_owned(),
                |scope| format!("{scope} estimated cost"),
            );
            rows.push(format!(
                "{label:23} {}",
                summary
                    .and_then(crate::usage::session_cost)
                    .unwrap_or_else(|| "—".into())
            ));
            let now = crate::session::epoch_millis();
            for (label, key) in [("Created", "created"), ("Last activity", "active")] {
                let age = info["time"][key].as_f64().map_or_else(
                    || "—".to_owned(),
                    |at| crate::projects::age_label(now.saturating_sub(at as u64)),
                );
                rows.push(format!("{label:23} {age}"));
            }
            if size.0 < crate::context_page::SIDE_FROM {
                let lines = crate::context_page::lines(app, page, rows, size.0, height);
                return Frame {
                    width: size.0,
                    lines,
                    cursor: None,
                };
            }
            let side = crate::context_page::SIDE_WIDTH;
            let body = crate::context_page::side_rows(size.1);
            let top = crate::atelier::bar_rows(size.1);
            let mut frame = frame_for(app, &Modal::None, size);
            let left = frame_for(app, &Modal::None, (size.0 - side, size.1));
            let panel = crate::context_page::lines(app, page, rows, side, body);
            for at in 0..body {
                let row = top + at;
                let (Some(target), Some(beside)) = (frame.lines.get_mut(row), left.lines.get(row))
                else {
                    break;
                };
                let mut cells = terminal::cells(beside, size.0 - side);
                cells.extend(panel.get(at).map_or_else(
                    || terminal::cells(&crate::chrome::empty(side), side),
                    |line| terminal::cells(line, side),
                ));
                *target = crate::chrome::line(
                    cells
                        .into_iter()
                        .filter(|(_, text)| !text.is_empty())
                        .collect(),
                    size.0,
                    crate::chrome::BACKGROUND,
                );
            }
            frame.cursor = None;
            return frame;
        }
        Modal::None => {
            let composer_rows = ((height.saturating_sub(3)) / 3).clamp(1, 5).min(body);
            let prediction = app.prediction_text();
            let answer = app.answer_question();
            let question = answer.clone();
            let (draft, caret) = if question.is_some() {
                if answer.is_some() {
                    app.child_answer
                        .view(width.saturating_sub(2).max(1), composer_rows)
                } else {
                    app.draft
                        .view(width.saturating_sub(2).max(1), composer_rows)
                }
            } else if crate::composer::worker(app) {
                (Vec::new(), (0, 0))
            } else if let Some(prediction) = prediction {
                (
                    crate::prediction::lines(
                        prediction,
                        &app.prediction_shortcut(),
                        width.saturating_sub(2).max(1),
                        composer_rows,
                    ),
                    (0, 0),
                )
            } else {
                app.draft.view(width.saturating_sub(2), composer_rows)
            };
            let editor = app
                .offered_editor_selection()
                .filter(|_| !crate::composer::worker(app) && answer.is_none());
            let chat = body.saturating_sub(draft.len() + usize::from(editor.is_some()));
            let all = transcript(app, width);
            let start = transcript_start(app, &all, chat);
            if let Some(question) = &question {
                lines.extend(child_question_lines(
                    app,
                    question,
                    width,
                    chat,
                    answer.is_some(),
                ));
            } else if all.len == 0 && app.id.is_none() {
                lines.push(Line::new("Start with a conversation.", Ink::Subdued));
            } else if all.len == 0 && chat > 0 {
                let text = if app.fresh {
                    "No messages in this Session."
                } else {
                    "Loading Session"
                };
                lines.push(Line::new(text, Ink::Subdued));
            }
            if question.is_none() {
                lines.extend(all.visible(start, chat));
            }
            while lines.len()
                < height.saturating_sub(draft.len() + 1 + usize::from(editor.is_some()))
            {
                lines.push(Line::new("", Ink::Normal));
            }
            if let Some(editor) = editor {
                lines.push(Line::new(
                    format!(
                        "  Editor: {} · {}",
                        editor["filePath"].as_str().unwrap_or_default(),
                        if app.editor_sent { "sent" } else { "pending" }
                    ),
                    Ink::Subdued,
                ));
            }
            if composer_rows > 0 && !draft.is_empty() {
                let first = lines.len();
                for (index, text) in draft.into_iter().enumerate() {
                    let mut line = Line::new(
                        if index == 0
                            && app.child_answer_submitted()
                            && app.child_answer.text().is_empty()
                        {
                            "> Answer accepted".into()
                        } else if index == 0
                            && answer.is_some()
                            && app.child_answer.text().is_empty()
                        {
                            "> Enter answer".into()
                        } else if index == 0 && app.id.is_none() && app.draft.text().is_empty() {
                            "> Message YCoding…".into()
                        } else {
                            format!("{}{text}", if index == 0 { "> " } else { "  " })
                        },
                        if prediction.is_some() {
                            Ink::Subdued
                        } else {
                            Ink::Composer
                        },
                    );
                    if question.is_none() && prediction.is_none() {
                        highlight_clipboard(
                            &mut line,
                            app.draft.clipboard_columns(
                                index,
                                width.saturating_sub(2).max(1),
                                composer_rows,
                            ),
                            2,
                            width,
                        );
                        terminal::highlight_skills(
                            &mut line,
                            app.draft.skill_columns(
                                index,
                                width.saturating_sub(2).max(1),
                                composer_rows,
                                &app.skill_catalog,
                            ),
                            2,
                            width,
                        );
                        highlight_draft_selection(
                            &mut line,
                            app.draft.selected_columns(
                                index,
                                width.saturating_sub(2).max(1),
                                composer_rows,
                            ),
                            &text,
                            2,
                            width,
                        );
                    }
                    lines.push(line);
                }
                cursor = (!app.child_answer_submitted() || !app.child_answer.text().is_empty())
                    .then_some((
                        (inset + 2 + caret.0).min(size.0 - 1) as u16,
                        (first + caret.1).min(height - 1) as u16,
                    ));
            }
        }
        Modal::Models {
            stage,
            filter,
            selected,
        } => {
            let rows = crate::model::options(
                &app.models,
                stage,
                &filter.text(),
                app.actions.models.as_ref(),
                &app.providers,
            )
            .into_iter()
            .map(|choice| choice.title)
            .collect::<Vec<_>>();
            let title = crate::model::title(stage, &app.models, &app.providers);
            picker(
                &mut lines,
                &format!("{title}  {}", filter.text()),
                &rows,
                *selected,
                body,
                "No matching models",
            );
        }
        Modal::Approval(_)
        | Modal::Attachments(_)
        | Modal::AttachmentLoading(_)
        | Modal::Image(_)
        | Modal::Files(_)
        | Modal::Undo(_)
        | Modal::Answer(_)
        | Modal::Terminals(_)
        | Modal::Shells(_)
        | Modal::Decisions(_)
        | Modal::Pending(_)
        | Modal::PendingEdit => {}
        Modal::ShellOutput {
            shell, text, back, ..
        } => {
            return shell_frame(
                shell,
                &shell.project(&app.transcript.info),
                text,
                &app.shell_notice,
                *back,
                &app.keymap,
                size,
                now,
            );
        }
        Modal::Changes { selected, detail } => {
            if let Some(group) =
                detail.and_then(|offset| app.changes.get(*selected).map(|group| (group, offset)))
            {
                let (group, offset) = group;
                let diff = captured_picker_rows(
                    group,
                    size,
                    app.settings.diff_viewer().2,
                    app.settings.diff_wrap(),
                );
                lines.push(Line::new(
                    field(group, "path").unwrap_or("Captured changes"),
                    Ink::Primary,
                ));
                let room = body.saturating_sub(1);
                let first = offset.min(diff.len().saturating_sub(room));
                lines.extend(diff.into_iter().skip(first).take(room));
            }
        }
        Modal::Commands(_)
        | Modal::Agents(_)
        | Modal::Mcp(_)
        | Modal::Service(_)
        | Modal::Chrome(_)
        | Modal::Keys(_)
        | Modal::Scrap
        | Modal::Shortcuts(_)
        | Modal::Voice
        | Modal::Interaction
        | Modal::Projects(_)
        | Modal::Meeting
        | Modal::Swarm(_)
        | Modal::Operations(_)
        | Modal::Tool(_)
        | Modal::Workspaces(_)
        | Modal::Sessions(_)
        | Modal::DotThreads(_)
        | Modal::SessionMemory(_) => {}
        Modal::Decision | Modal::Help | Modal::MemberExecution { .. } | Modal::Update(_) => {}
        Modal::DecisionHistory(selected) => {
            for (text, active) in
                crate::decision_history::frame_lines(&app.decision_history, *selected, body)
            {
                lines.push(Line::new(
                    text,
                    if active { Ink::Selected } else { Ink::Normal },
                ));
            }
        }
    }
    if height >= 3 {
        lines.resize_with(height - 1, || Line::new("", Ink::Normal));
        let footer = match modal {
            Modal::None if matches!(app.modal, Modal::Decision) => "",
            Modal::None if width < 60 => {
                if app.fresh {
                    "Enter send · ^Q queue · ^X ? help"
                } else {
                    "Draft retained · ^R refresh · ^C quit"
                }
            }
            Modal::None => {
                if app.fresh {
                    "Enter send · Ctrl+Q queue · Ctrl+X ? shortcuts · Ctrl+C quit"
                } else {
                    "Draft retained · Ctrl+R refresh · Ctrl+C quit"
                }
            }
            Modal::Models { .. } => "Type to filter · ↑↓ select · Enter choose · Esc close",
            Modal::Changes {
                detail: Some(_), ..
            } => "↑↓ scroll · Home/End jump · Ctrl+R retry · Esc back",
            Modal::Commands(_)
            | Modal::Agents(_)
            | Modal::Mcp(_)
            | Modal::Service(_)
            | Modal::Chrome(_)
            | Modal::Keys(_)
            | Modal::Voice
            | Modal::Interaction
            | Modal::Projects(_)
            | Modal::Meeting
            | Modal::Swarm(_)
            | Modal::Operations(_)
            | Modal::Tool(_)
            | Modal::Workspaces(_)
            | Modal::Usage(_)
            | Modal::Scrap
            | Modal::Shortcuts(_)
            | Modal::Sessions(_)
            | Modal::DotThreads(_)
            | Modal::Approval(_)
            | Modal::Terminals(_)
            | Modal::Attachments(_)
            | Modal::AttachmentLoading(_)
            | Modal::Image(_)
            | Modal::Files(_)
            | Modal::Undo(_)
            | Modal::Answer(_)
            | Modal::Shells(_)
            | Modal::ShellOutput { .. }
            | Modal::Changes { .. }
            | Modal::Decisions(_)
            | Modal::Pending(_)
            | Modal::PendingEdit
            | Modal::Decision
            | Modal::Help
            | Modal::MemberExecution { .. }
            | Modal::Update(_) => "",
            Modal::SessionMemory(_) => "",
            Modal::Context(_) => "↑↓ select · Enter expand · ←→ turn · Esc back",
            Modal::DecisionHistory(_) => crate::decision_history::FOOTER,
        };
        let history = normal_history_start(app).then_some("Beginning of history");
        let footer = if width >= 84 && matches!(modal, Modal::None) {
            history.map_or_else(|| footer.into(), |state| format!("{footer} · {state}"))
        } else {
            footer.into()
        };
        lines.push(Line::new(footer, Ink::Subdued));
    }
    lines.truncate(height);
    for line in &mut lines {
        let text = terminal::trim_cells(&terminal::safe(&line.text), width);
        line.text = format!("{}{text}", " ".repeat(inset));
        if inset > 0 && !line.spans.is_empty() {
            line.spans
                .insert(0, (Default::default(), " ".repeat(inset)));
        }
    }
    Frame {
        width: size.0,
        lines,
        cursor,
    }
}

fn normal_history_start(app: &App) -> bool {
    app.transcript.anchor.is_some() && app.transcript.before.is_none() && app.fresh
}

pub(crate) fn picker_start(selected: usize, count: usize, body: usize) -> usize {
    if selected >= count {
        0
    } else {
        selected.saturating_sub(body.saturating_sub(2))
    }
}

fn picker(
    lines: &mut Vec<Line>,
    title: &str,
    items: &[String],
    selected: usize,
    body: usize,
    empty: &str,
) {
    if body == 0 {
        return;
    }
    lines.push(Line::new(title, Ink::Primary));
    if body == 1 {
        return;
    }
    if items.is_empty() {
        lines.push(Line::new(empty, Ink::Subdued));
        return;
    }
    let first = picker_start(selected, items.len(), body);
    lines.extend(
        items
            .iter()
            .enumerate()
            .skip(first)
            .take(body - 1)
            .map(|(index, text)| {
                if index == selected {
                    Line::new(format!("▸ {text}"), Ink::Selected)
                } else {
                    Line::new(format!("  {text}"), Ink::Normal)
                }
            }),
    );
}

fn agent_display_name(agents: &[Value], id: &str) -> String {
    agents
        .iter()
        .find(|agent| field(agent, "id") == Some(id))
        .and_then(|agent| field(agent, "name"))
        .map_or_else(|| chrome::titlecase(id), str::to_owned)
}

pub(crate) fn resolved_session_agent(app: &App) -> Option<&str> {
    let info = app.session_info();
    if let Some(agent) = field(info, "agent") {
        return Some(agent);
    }
    if let Some(agent) = app
        .transcript
        .messages
        .iter()
        .rev()
        .filter(|message| message["type"] == "assistant")
        .find_map(|message| field(message, "agent"))
    {
        return Some(agent);
    }
    (info.is_object() && field(info, "parentID").is_none())
        .then(|| {
            app.selectable_agents()
                .first()
                .and_then(|agent| field(agent, "id"))
        })
        .flatten()
}

pub(crate) fn session_identity(app: &App) -> chrome::Identity<'_> {
    let info = app.session_info();
    let own = app.preferred_models.get(&app.id).unwrap_or(&info["model"]);
    let model = Some(own)
        .filter(|model| field(model, "providerID").is_some())
        .or_else(|| {
            app.transcript
                .info
                .is_object()
                .then(|| crate::target::model_ref(app))
                .flatten()
        })
        .unwrap_or(own);
    chrome::Identity {
        agent: resolved_session_agent(app).map(|agent| {
            (
                agent_display_name(&app.agents, agent),
                chrome::agent_color(&app.agents, agent),
            )
        }),
        model: chrome::model_label(model, &app.models, &app.providers),
        model_speed_ink: chrome::model_speed_ink(model, &app.models),
        variant: field(model, "variant"),
        pending: pending_agent(app).into_iter().collect(),
    }
}

fn pending_agent(app: &App) -> Option<String> {
    let pending = app.preferred_agents.get(&app.id)?;
    let name = agent_display_name(&app.agents, pending);
    let current = resolved_session_agent(app).map(|id| agent_display_name(&app.agents, id));
    (current.map(|agent| agent.to_lowercase()) != Some(name.to_lowercase()))
        .then(|| format!("→ {name}"))
}

fn review_count_label(app: &App) -> Option<String> {
    let count = crate::composer::review_count(app);
    (app.online && app.id.is_some() && count > 0).then(|| format!(" · Review {count}"))
}

pub(crate) fn review_cue_at(
    app: &App,
    frame: &Frame,
    size: (usize, usize),
    row: usize,
    col: usize,
) -> bool {
    if !app.online || app.id.is_none() || row != usize::from(size.1 >= 14) || col >= size.0 {
        return false;
    }
    let (Some(line), Some(review)) = (frame.lines.get(row), review_count_label(app)) else {
        return false;
    };
    let label = review.trim_start_matches(" · ");
    line.text.rfind(label).is_some_and(|start| {
        let first = terminal::cell_width(&line.text[..start]);
        (first..first + terminal::cell_width(label)).contains(&col)
    })
}

pub(crate) fn top_status(app: &App, tick: usize) -> chrome::Status {
    if let Some(when) = app.leader
        && when.elapsed() <= std::time::Duration::from_secs(2)
    {
        return chrome::Status {
            label: "then: l Sessions · n New · q Pending · r Decisions · ? Help".into(),
            color: chrome::INFO,
            spinner: None,
        };
    }
    if app.answer_pending() || app.approval_pending() {
        return chrome::Status {
            label: if app.approval_pending() {
                "Approval pending"
            } else {
                "Answer pending"
            }
            .into(),
            color: chrome::INFO,
            spinner: None,
        };
    }
    if let Some((message, failed)) = app.discovery_notice() {
        return chrome::Status {
            label: terminal::safe(&message),
            color: if failed {
                chrome::WARNING
            } else {
                chrome::INFO
            },
            spinner: None,
        };
    }
    if app.danger && app.online && (app.id.is_none() || app.fresh) {
        return chrome::Status {
            label: terminal::safe(&app.notice),
            color: chrome::ERROR,
            spinner: None,
        };
    }
    if app.message_menu.is_some() && app.notice.starts_with(crate::message_menu::NOTICE) {
        return chrome::Status {
            label: terminal::safe(&app.notice),
            color: chrome::INFO,
            spinner: None,
        };
    }
    session_status(app, tick)
}

pub(crate) fn chosen(app: &App) -> crate::atelier::Chosen {
    if app.id.is_some() {
        let identity = session_identity(app);
        return crate::atelier::Chosen {
            agent: identity.agent,
            model: identity.model,
            speed: identity.model_speed_ink,
            variant: identity.variant.map(str::to_owned),
            pending: identity.pending.into_iter().next(),
        };
    }
    let model = crate::target::model(app);
    crate::atelier::Chosen {
        agent: crate::target::agent(app).and_then(|agent| {
            let id = field(agent, "id")?;
            Some((
                field(agent, "name").map_or_else(|| chrome::titlecase(id), str::to_owned),
                chrome::agent_color(&app.agents, id),
            ))
        }),
        model: {
            let label = model
                .as_ref()
                .and_then(|model| chrome::model_label(model, &app.models, &app.providers));
            if crate::target::is_auto(app) {
                Some(label.map_or_else(|| "Auto".into(), |label| format!("Auto · {label}")))
            } else {
                label
            }
        },
        speed: model
            .as_ref()
            .and_then(|model| chrome::model_speed_ink(model, &app.models)),
        variant: model
            .as_ref()
            .and_then(|model| field(model, "variant"))
            .map(str::to_owned),
        pending: None,
    }
}

pub(crate) fn session_status(app: &App, tick: usize) -> chrome::Status {
    use crate::chrome::{SUBDUED, SUCCESS, WARNING};
    if !app.online {
        let label = if app.notice == "Connecting" {
            "Connecting…"
        } else {
            "Reconnecting…"
        };
        return chrome::Status {
            label: label.into(),
            color: SUBDUED,
            spinner: None,
        };
    }
    if let Some(error) = &app.session_sync_error {
        return chrome::Status {
            label: format!("{} · Ctrl+R", terminal::safe(error)),
            color: WARNING,
            spinner: None,
        };
    }
    if app.id.is_some() && !app.transcript.info.is_object() {
        return chrome::Status {
            label: "Loading session…".into(),
            color: SUBDUED,
            spinner: None,
        };
    }
    if let Some(problem) = app.model_switch_problem() {
        return chrome::Status {
            label: terminal::safe(problem),
            color: WARNING,
            spinner: None,
        };
    }
    if app.preferred_models.contains_key(&app.id) && app.id.is_some() {
        return chrome::Status {
            label: "Model pending".into(),
            color: chrome::INFO,
            spinner: None,
        };
    }
    let (label, color, spinner) = if app.transcript.running {
        let frame = if app.settings.animations() {
            ["..●", ".●.", "●.."][tick % 3]
        } else {
            "⋯"
        };
        ("", SUCCESS, Some(frame))
    } else if app
        .transcript
        .messages
        .iter()
        .rev()
        .find(|message| message["type"] == "assistant")
        .and_then(|message| field(&message["error"], "type"))
        .is_some_and(|kind| kind.starts_with("provider."))
    {
        ("provider error", crate::chrome::ERROR, None)
    } else if app.id.is_some() && !app.fresh {
        ("", SUBDUED, None)
    } else {
        ("ready", SUBDUED, None)
    };
    let deferred = app.autonomy["effective"]["deferred"] == true;
    let color = chrome::autonomy_accent(&app.autonomy).unwrap_or(color);
    let mut label = if deferred {
        format!("deferred · {label}")
    } else {
        label.into()
    };
    if let Some(review) = review_count_label(app) {
        label.push_str(&review);
    }
    chrome::Status {
        label,
        color,
        spinner,
    }
}

pub(crate) fn rail_hit(
    app: &App,
    size: (usize, usize),
    row: usize,
    col: usize,
) -> Option<crate::rail::Target> {
    let placement = crate::rail::placement(app, size.0)?;
    let cols = crate::rail::columns(placement, size.0);
    let header = session_header_rows(app, size.1);
    let start = if crate::rail::docked_left(app, size.0) {
        0
    } else {
        size.0 - cols
    };
    if !(start..start + cols).contains(&col)
        || !(header..size.1.saturating_sub(bar_rows(size.1))).contains(&row)
    {
        return None;
    }
    let rows = size.1.saturating_sub(header + bar_rows(size.1));
    if row == header + 1 {
        return crate::rail::tab_at(app.rail.tab, cols, col - start).map(crate::rail::Target::Tab);
    }
    let rail = crate::rail::render(app, cols, crate::rail::width(size.0), rows);
    rail.targets
        .into_iter()
        .find(|(target_row, _)| *target_row + header == row)
        .map(|(_, target)| target)
}

struct SessionGeometry {
    compact: bool,
    top_padding: bool,
    header_rows: usize,
    sibling_rows: usize,
    placement: Option<crate::rail::Placement>,
    rail_cols: usize,
    main: usize,
    text_width: usize,
    draft_width: usize,
    viewport: usize,
    content_width: usize,
    draft: Vec<String>,
    ghost: bool,
    caret: (usize, usize),
    picker: Vec<Line>,
    live_rows: usize,
    live_spots: Vec<crate::atelier::Hotspot>,
    picker_caret: Option<(u16, u16)>,
    economics: Vec<Line>,
    find: Option<(Vec<Line>, usize)>,
    tray: usize,
    rule: usize,
    dock: usize,
    body_rows: usize,
    footer_start: usize,
}

#[derive(Clone, Copy)]
pub(crate) struct DecisionDock {
    pub left: usize,
    pub width: usize,
    pub top: usize,
    pub height: usize,
}

pub(crate) const DOCKED_COMPOSER_ROWS: usize = 5 + crate::atelier::MIN_TEXT_ROWS;
const DOCKED_COMPOSER_MIN_HEIGHT: usize = 30;

pub(crate) fn docked_composer_rows(height: usize) -> usize {
    if height >= DOCKED_COMPOSER_MIN_HEIGHT {
        DOCKED_COMPOSER_ROWS
    } else {
        0
    }
}

pub(crate) fn decision_dock_budget(
    app: &App,
    (width, height): (usize, usize),
) -> Option<DecisionDock> {
    if !matches!(app.modal, Modal::Decision)
        || app.decision_page && crate::review_dialog::page::fits((width, height))
        || app.id.is_none()
        || app.frontend_route().is_some()
        || width == 0
        || height < 14
    {
        return None;
    }
    let (left, dock_width) = if app.sheets.view == crate::sheet::View::Focus {
        let range = track(app, width);
        (range.start, range.len())
    } else {
        (0, width)
    };
    let bottom = height - bar_rows(height) - docked_composer_rows(height);
    let body = bottom - session_header_rows(app, height);
    let height =
        crate::review_dialog::MAX_ROWS.min((body * 2 / 3).max(body.saturating_sub(1).min(7)));
    Some(DecisionDock {
        left,
        width: dock_width,
        top: bottom - height,
        height,
    })
}

pub(crate) fn decision_dock(app: &App, size: (usize, usize)) -> Option<DecisionDock> {
    let budget = decision_dock_budget(app, size)?;
    let panel = crate::review_dialog::layout(app, size).dialog.panel;
    Some(DecisionDock {
        left: budget.left,
        width: budget.width,
        top: panel.y,
        height: panel.lines.len(),
    })
}

impl SessionGeometry {
    fn new(app: &App, (width, height): (usize, usize)) -> Self {
        let dock = decision_dock(app, (width, height));
        let placement = crate::rail::placement(app, width);
        let rail_cols = placement.map_or(0, |placement| crate::rail::columns(placement, width));
        let main = track(app, width).len();
        let text_width = main.saturating_sub(6).max(1);
        let draft_width = crate::atelier::text_width(main);
        let viewport = crate::atelier::max_text_rows(height);
        let answering = app.answer_question().is_some();
        let prediction = app.prediction_text();
        let (draft, caret) = if answering {
            app.child_answer
                .view(draft_width, height.saturating_sub(13).clamp(1, viewport))
        } else if let Some(prediction) = prediction {
            (
                crate::prediction::lines(
                    prediction,
                    &app.prediction_shortcut(),
                    draft_width,
                    height.saturating_sub(12).max(1),
                ),
                (0, 0),
            )
        } else {
            app.draft.view(
                draft_width,
                if dock.is_some() {
                    crate::atelier::MIN_TEXT_ROWS
                } else {
                    viewport
                },
            )
        };
        let header_rows = session_header_rows(app, height);
        let footer_start = height.saturating_sub(bar_rows(height));
        let (mut picker, picker_caret) = if dock.is_some() {
            (Vec::new(), None)
        } else {
            crate::composer::panel(app, main, height, app.presentation_time())
        };
        let can_use_padding = dock.is_none()
            && !answering
            && !crate::composer::worker(app)
            && app.clipboard_notice.is_none()
            && crate::undo::notice(app).is_none()
            && app.offered_editor_selection().is_none();
        let share_padding = width < 148 && height <= 24 && can_use_padding;
        let panel_rows = picker.len();
        let mut live_spots = Vec::new();
        let live_rows = if dock.is_none() && app.sheets.view == crate::sheet::View::Focus {
            let mut rows = crate::live::rows(app, main);
            let count = if panel_rows == 0 { rows.len() } else { 0 };
            if rows.is_empty()
                && !share_padding
                && panel_rows == 0
                && height >= 20
                && app.id.is_some()
                && !answering
                && app.collapsed_request().is_none()
                && !crate::find::engaged(app)
            {
                rows.push(chrome::empty(main));
            }
            if panel_rows == 0
                && !answering
                && !crate::find::engaged(app)
                && app.collapsed_request().is_none()
                && app.rail.tab == crate::rail::Tab::Running
                && placement.is_some()
                && crate::rail::side::has_running_work(app)
            {
                let start = rows.len();
                let mut spots = Vec::new();
                let mut canvas = crate::projects::Canvas::new((main, 1));
                crate::live::draw_summary(
                    &mut canvas,
                    &mut spots,
                    vec![crate::rail::side::Summary::Links],
                    (3, 0, main.saturating_sub(6), 1),
                );
                if !spots.is_empty() {
                    live_spots.extend(spots.into_iter().map(|spot| spot.shifted(start)));
                    rows.extend(canvas.frame(None).lines);
                }
                if let Some(line) =
                    crate::live::starters(app, main, height, rows.len(), &mut live_spots)
                {
                    rows.push(line);
                }
            }
            picker.extend(rows);
            count
        } else {
            0
        };
        let economics = if dock.is_some()
            || answering
            || crate::composer::blocked(app)
            || app.child_answer_blocked()
        {
            Vec::new()
        } else {
            crate::composer::economics(app, text_width)
        };
        let find = dock
            .is_none()
            .then(|| crate::find::bar(app, main))
            .flatten();
        picker.extend(find.iter().flat_map(|(lines, _)| lines.iter().cloned()));
        if dock.is_none()
            && matches!(app.modal, Modal::None)
            && crate::composer::visible(app).is_none()
            && let Some(request) = app.collapsed_request()
        {
            picker.push(collapsed_decision_bar(request, main));
        }
        let tray = if dock.is_none()
            && height >= 20
            && matches!(app.modal, Modal::None)
            && crate::composer::visible(app).is_none()
            && !answering
        {
            crate::image_view::tray(app, main)
        } else {
            Vec::new()
        };
        let tray_rows = tray.len();
        picker.extend(tray);
        let compact = width >= 148 && can_use_padding && economics.is_empty();
        let top_padding = !compact && (live_rows == 0 || !share_padding);
        let body_rows = if economics.is_empty() {
            usize::from(top_padding) + draft_rows(height, draft.len())
        } else {
            economics.len()
        };
        let rule = match dock {
            Some(dock) if docked_composer_rows(height) == 0 => dock.top,
            _ => footer_start
                .saturating_sub(body_rows + 3 + usize::from(!compact))
                .max(header_rows + picker.len())
                .min(footer_start.saturating_sub(1))
                .max(header_rows),
        };
        Self {
            compact,
            top_padding,
            header_rows,
            sibling_rows: if (!answering || height >= 21)
                && rule >= header_rows + picker.len() + 3
                && crate::composer::siblings(app, text_width).is_some()
            {
                3
            } else {
                0
            },
            placement,
            rail_cols,
            main,
            text_width,
            draft_width,
            viewport,
            content_width: transcript_width(app, main.saturating_sub(5)),
            draft,
            ghost: prediction.is_some(),
            caret,
            picker,
            live_rows,
            live_spots,
            picker_caret,
            economics,
            find,
            tray: tray_rows,
            rule,
            dock: dock
                .filter(|_| docked_composer_rows(height) > 0)
                .map_or(0, |dock| dock.height),
            body_rows,
            footer_start,
        }
    }

    fn chat_rows(&self) -> usize {
        self.rule
            .saturating_sub(self.dock + self.header_rows + self.picker.len() + self.siblings())
    }

    fn siblings(&self) -> usize {
        self.sibling_rows
    }

    fn draft_start(&self) -> usize {
        self.rule + 1 + usize::from(self.top_padding)
    }
}

fn collapsed_decision_bar(request: &crate::decision::Pending, width: usize) -> Line {
    let style = |fg| crate::style::ContentStyle {
        foreground_color: Some(fg),
        background_color: Some(chrome::BACKGROUND),
        ..crate::style::ContentStyle::default()
    };
    chrome::line(
        vec![
            (style(chrome::TEXT), "   ".into()),
            (
                style(chrome::WARNING),
                format!("{} pending", request.kind_label()),
            ),
            (style(chrome::SUBDUED), " · Enter to review".into()),
        ],
        width,
        chrome::BACKGROUND,
    )
}

pub(crate) fn collapsed_decision_at(app: &App, size: (usize, usize), row: usize) -> bool {
    matches!(app.modal, Modal::None)
        && crate::composer::visible(app).is_none()
        && app.collapsed_request().is_some()
        && size.1 >= 14
        && if app.sheets.view == crate::sheet::View::Focus {
            SessionGeometry::new(app, size).rule == row + 1
        } else {
            BoardLayout::new(app, size).region.end == row
        }
}

fn child_question_text(question: &crate::composer::ChildQuestion, width: usize) -> Vec<String> {
    question
        .text
        .lines()
        .flat_map(|line| terminal::wrap(&terminal::safe(line), width.saturating_sub(6).max(1)))
        .collect()
}

pub(crate) fn child_question_viewport(
    app: &App,
    size: (usize, usize),
    question: &crate::composer::ChildQuestion,
) -> (usize, usize) {
    let (width, room) = if size.1 >= 14 {
        let layout = SessionGeometry::new(app, size);
        (layout.main, layout.chat_rows())
    } else {
        let (width, height, _) = dimensions(size);
        let body = height.saturating_sub(3);
        let composer = (height.saturating_sub(3) / 3).clamp(1, 5).min(body);
        let (draft, _) = app
            .child_answer
            .view(width.saturating_sub(2).max(1), composer);
        (width, body.saturating_sub(draft.len()))
    };
    (
        room.saturating_sub(2).min(6),
        child_question_text(question, width).len(),
    )
}

fn child_question_lines(
    app: &App,
    question: &crate::composer::ChildQuestion,
    width: usize,
    room: usize,
    answering: bool,
) -> Vec<Line> {
    if room == 0 {
        return Vec::new();
    }
    let shortcut = app.keymap.display("session_child_first");
    let label = if answering && app.child_answer_stale() {
        "question changed or resolved"
    } else {
        "awaiting input"
    };
    let hint = if shortcut.is_empty() {
        "Subagents".to_owned()
    } else {
        format!("{shortcut} Subagents")
    };
    let title = format!("? {} {label} · {hint}", terminal::safe(&question.agent));
    let mut lines = vec![chrome::body(&title, chrome::WARNING, 3, width)];
    let text = child_question_text(question, width);
    let limit = room.saturating_sub(2).min(6);
    let offset = if answering {
        app.child_answer_offset
            .min(text.len().saturating_sub(limit))
    } else {
        0
    };
    lines.extend(
        text.iter()
            .skip(offset)
            .take(limit)
            .map(|line| chrome::body(line, chrome::WARNING, 3, width)),
    );
    if lines.len() < room {
        if answering {
            let paging = text.len() > limit;
            let notice = &app.child_answer_notice;
            let hint = if paging {
                "Esc cancel · PgUp/PgDn question"
            } else {
                "Esc cancel"
            };
            let text = if notice.is_empty() {
                hint.to_owned()
            } else {
                format!("{hint} · {notice}")
            };
            lines.push(chrome::body(&text, chrome::SUBDUED, 3, width));
        } else {
            lines.push(
                chrome::body("Answer", chrome::INFO, 3, width).action(Hit::Toggle {
                    target: "child-answer".into(),
                    message: question.target.child.clone(),
                    part: question.target.question.clone(),
                }),
            );
        }
    }
    lines
}

fn track(app: &App, width: usize) -> std::ops::Range<usize> {
    let placement = crate::rail::placement(app, width);
    let right = placement.map_or(0, |placement| crate::rail::columns(placement, width));
    let left = if crate::rail::docked_left(app, width) {
        right
    } else {
        0
    };
    let end = if left > 0 {
        width
    } else {
        session_main_width(width, placement, right)
    };
    let inset = crate::rail::inset(app, width) + left;
    let available = end.saturating_sub(inset);
    let start = inset + available.saturating_sub(148) / 2;
    start..start + available.min(148)
}

pub(crate) fn composer_width(app: &App, size: (usize, usize)) -> usize {
    let (width, height, _) = dimensions(size);
    if app.id.is_none() && !app.has_local_submissions() && height >= 10 {
        crate::home::geometry(app, size).text_width()
    } else if height >= 14 && app.sheets.view != crate::sheet::View::Focus {
        crate::atelier::text_width(size.0)
    } else if height >= 14 {
        crate::atelier::text_width(track(app, size.0).len())
    } else {
        width.saturating_sub(2).max(1)
    }
}

pub(crate) fn transcript_columns(app: &App, size: (usize, usize)) -> std::ops::Range<usize> {
    if size.1 >= 14 {
        let layout = SessionGeometry::new(app, size);
        let visible = if layout.placement == Some(crate::rail::Placement::Overlay) {
            size.0.saturating_sub(layout.rail_cols)
        } else {
            layout.main
        };
        let offset = track(app, size.0).start;
        let end = offset + (3 + layout.content_width).min(visible);
        (offset + 3)
            .max(crate::rail::sessions_width(app, size.0))
            .min(end)..end
    } else {
        let (width, _, inset) = dimensions(size);
        inset..(inset + width).min(size.0)
    }
}

pub(crate) fn chrome_selection_plane(
    app: &App,
    (width, height): (usize, usize),
    row: usize,
    col: usize,
) -> Option<(std::ops::Range<usize>, std::ops::Range<usize>)> {
    if col >= width || row >= height {
        return None;
    }
    let landing = app.id.is_none() && !app.has_local_submissions() && height >= 10;
    let (header, footer) = if landing || height >= 14 {
        (session_header_rows(app, height), bar_rows(height))
    } else {
        (2, 1)
    };
    if row < header {
        return Some((0..header.min(height), 0..width));
    }
    let footer_start = height.saturating_sub(footer);
    if row >= footer_start {
        return Some((footer_start..height, 0..width));
    }
    let placement = crate::rail::placement(app, width).filter(|_| height >= 14 && !landing)?;
    let cols = crate::rail::columns(placement, width);
    if crate::rail::docked_left(app, width) {
        return (col + 1 < cols).then_some((header..footer_start, 0..cols.saturating_sub(1)));
    }
    let rail = width - cols;
    let content = rail.saturating_add(1).min(width);
    (col >= content).then_some((header..footer_start, content..width))
}

fn session_main_width(
    width: usize,
    placement: Option<crate::rail::Placement>,
    rail_cols: usize,
) -> usize {
    if placement == Some(crate::rail::Placement::Docked) {
        width.saturating_sub(rail_cols)
    } else {
        width
    }
}

pub(crate) struct ComposerArea {
    pub top: usize,
    pub left: usize,
    pub rows: usize,
    pub columns: usize,
    pub width: usize,
    pub viewport: usize,
}

impl ComposerArea {
    pub(crate) fn hit(&self, row: usize, col: usize) -> Option<(usize, usize)> {
        let row = row.checked_sub(self.top)?;
        let col = col.checked_sub(self.left)?;
        (row < self.rows && col < self.columns).then_some((row, col))
    }

    pub(crate) fn endpoint(&self, row: usize, col: usize) -> (usize, usize) {
        if row < self.top {
            return (0, 0);
        }
        if row >= self.top + self.rows {
            return (self.rows - 1, self.columns - 1);
        }
        (
            row - self.top,
            col.saturating_sub(self.left).min(self.columns - 1),
        )
    }
}

pub(crate) fn composer_area(app: &App, size: (usize, usize)) -> Option<ComposerArea> {
    if !matches!(app.modal, Modal::None)
        || app.slash.is_some()
        || crate::find::engaged(app)
        || crate::composer::worker(app)
        || app.inline_child_answer()
    {
        return None;
    }
    let (width, height) = size;
    if width == 0 || height < 4 {
        return None;
    }
    if app.id.is_none() && !app.has_local_submissions() && height >= 10 {
        let home = crate::home::geometry(app, size);
        return Some(ComposerArea {
            top: home.sheet_top + 2,
            left: home.text_left(),
            rows: home.draft.len().max(1),
            columns: home.text_width(),
            width: home.text_width(),
            viewport: home.viewport,
        });
    }
    if app.id.is_some() && app.sheets.view != crate::sheet::View::Focus && height >= 14 {
        return Some(BoardLayout::new(app, size).area);
    }
    if height < 14 {
        let (inner, _, inset) = dimensions(size);
        let viewport = ((height - 3) / 3).clamp(1, 5);
        let width = inner.saturating_sub(2).max(1);
        let rows = app.draft.view(width, viewport).0.len();
        let columns = inner.saturating_sub(2);
        return (columns > 0).then_some(ComposerArea {
            top: height - 1 - rows,
            left: inset + 2,
            rows,
            columns,
            width,
            viewport,
        });
    }
    let layout = SessionGeometry::new(app, size);
    let visible_width = if layout.placement == Some(crate::rail::Placement::Overlay) {
        width - layout.rail_cols
    } else {
        layout.main
    };
    let top = layout.draft_start();
    let rows = layout
        .footer_start
        .saturating_sub(top)
        .min(if layout.ghost {
            1
        } else {
            layout.draft.len().max(1)
        });
    let columns = layout
        .draft_width
        .min(visible_width.saturating_sub(crate::atelier::TEXT_COLUMN));
    (rows > 0 && columns > 0).then_some(ComposerArea {
        top,
        left: track(app, width).start + crate::atelier::TEXT_COLUMN,
        rows,
        columns,
        width: layout.draft_width,
        viewport: layout.viewport,
    })
}

pub(crate) fn attachment_tray_hit(
    app: &App,
    size: (usize, usize),
    row: usize,
    col: usize,
) -> Option<usize> {
    if size.1 < 14 || (app.id.is_none() && !app.has_local_submissions()) {
        return None;
    }
    let tray = if app.sheets.view == crate::sheet::View::Focus {
        let layout = SessionGeometry::new(app, size);
        layout.rule.checked_sub(layout.tray)?..layout.rule
    } else {
        BoardLayout::new(app, size).tray
    };
    if !tray.contains(&row) {
        return None;
    }
    let inset = if app.sheets.view == crate::sheet::View::Focus {
        track(app, size.0).start
    } else {
        0
    };
    crate::pictures::thumbnail_at(
        inset + crate::image_view::TRAY_LEFT,
        app.draft.images().len(),
        col,
    )
}

pub(crate) fn composer_hit(
    app: &App,
    size: (usize, usize),
    row: usize,
    col: usize,
) -> Option<(usize, usize, usize, usize)> {
    let area = composer_area(app, size)?;
    let (row, col) = area.hit(row, col)?;
    Some((row, col, area.width, area.viewport))
}

pub(crate) fn overlay_slash(
    lines: &mut [crate::terminal::Line],
    app: &App,
    width: usize,
    cols: std::ops::Range<usize>,
    rule: usize,
    entries: &[crate::slash::Entry],
    selected: usize,
) {
    if !matches!(app.modal, Modal::None) {
        return;
    }
    let draft = app.draft.text();
    let search = crate::slash::search(&draft, app.draft.cursor());
    let shown = crate::slash::matches(entries, search);
    let popup = crate::slash::popup(entries, &shown, selected, search, cols.len(), rule);
    for (offset, line) in popup.lines.into_iter().enumerate() {
        if let Some(base) = lines.get_mut(popup.top + offset) {
            *base = crate::slash::splice(base, width, line, cols.clone());
        }
    }
}

pub(crate) fn overlay_completion(
    lines: &mut [Line],
    app: &App,
    width: usize,
    cols: std::ops::Range<usize>,
    rule: usize,
) {
    let Some(state) = &app.completion else { return };
    if !matches!(app.modal, Modal::None) {
        return;
    }
    let entries = state.entries(&app.agents, &app.skill_catalog);
    let empty = if state.failed {
        "Could not search files. Keep typing to try again."
    } else if state.trigger.mode == crate::completion::Mode::Mention
        && state.pending
        && state.files.is_empty()
    {
        "Searching…"
    } else {
        match state.trigger.mode {
            crate::completion::Mode::Mention => "No matching files, agents, or references",
            crate::completion::Mode::Resource => "No matching skills or agents",
            crate::completion::Mode::Skill => "No matching skills",
        }
    };
    let popup = crate::slash::completion_popup(&entries, state.selected, cols.len(), rule, empty);
    for (offset, line) in popup.lines.into_iter().enumerate() {
        if let Some(base) = lines.get_mut(popup.top + offset) {
            *base = crate::slash::splice(base, width, line, cols.clone());
        }
    }
}

fn btw_back_label(app: &App, width: usize) -> Option<String> {
    if !crate::drafting::side_chat(app) {
        return None;
    }
    let label = if width < 40 {
        "↑"
    } else if width < 60 {
        "main"
    } else {
        "Back to main"
    };
    let hint = if width >= 120 {
        app.keymap.led("⌃x ↑")
    } else {
        String::new()
    };
    let text = if hint.is_empty() {
        label.to_owned()
    } else {
        format!("{hint} {label}")
    };
    Some(terminal::trim_cells(&text, width.saturating_sub(3)))
}

fn project_identity_label(app: &App, width: usize) -> Option<String> {
    let max = match width {
        0..=59 => return None,
        60..=99 => 12,
        100..=139 => 24,
        _ => 42,
    };
    crate::composer::project_identity(app).map(|(identity, _)| terminal::trim_cells(&identity, max))
}

pub(crate) fn session_frame(
    app: &App,
    size: (usize, usize),
    version: &str,
    home: Option<&str>,
    tick: usize,
) -> Frame {
    session_screen(app, size, version, home, tick).0
}

fn draft_rows(height: usize, rows: usize) -> usize {
    rows.max(if height < 24 {
        1
    } else {
        crate::atelier::MIN_TEXT_ROWS
    })
}

fn append_draft(app: &App, body: &mut Vec<Line>, draft: Vec<String>, main: usize, viewport: usize) {
    let draft_width = crate::atelier::text_width(main);
    if app.draft.text().is_empty() {
        body.push(chrome::body(
            "Message YCoding…",
            chrome::PLACEHOLDER,
            crate::atelier::TEXT_COLUMN,
            main,
        ));
    } else {
        for (index, text) in draft.into_iter().enumerate() {
            let mut line = chrome::body(&text, chrome::DRAFT, crate::atelier::TEXT_COLUMN, main);
            highlight_clipboard(
                &mut line,
                app.draft.clipboard_columns(index, draft_width, viewport),
                crate::atelier::TEXT_COLUMN,
                main,
            );
            terminal::highlight_skills(
                &mut line,
                app.draft
                    .skill_columns(index, draft_width, viewport, &app.skill_catalog),
                crate::atelier::TEXT_COLUMN,
                main,
            );
            highlight_draft_selection(
                &mut line,
                app.draft.selected_columns(index, draft_width, viewport),
                &text,
                crate::atelier::TEXT_COLUMN,
                main,
            );
            body.push(line);
        }
    }
}

struct BoardLayout {
    region: std::ops::Range<usize>,
    panel: Vec<Line>,
    panel_cursor: Option<(u16, u16)>,
    tray: std::ops::Range<usize>,
    area: ComposerArea,
    draft: Vec<String>,
    caret: (usize, usize),
}

impl BoardLayout {
    fn new(app: &App, (width, height): (usize, usize)) -> Self {
        let text = crate::atelier::text_width(width);
        let deciding = matches!(app.modal, Modal::Decision);
        let viewport = if deciding {
            crate::atelier::MIN_TEXT_ROWS
        } else {
            crate::atelier::max_text_rows(height)
        };
        let (draft, caret) = app.draft.view(text, viewport);
        let rows = if height <= 24 {
            draft.len().max(1)
        } else {
            draft_rows(height, draft.len())
        };
        let header = session_header_rows(app, height);
        let card = if deciding {
            docked_composer_rows(height)
        } else {
            crate::atelier::CARD_ROWS + rows
        };
        let top = height.saturating_sub(bar_rows(height) + card).max(header);
        let (panel, panel_cursor) = if deciding {
            let dialog = crate::review_dialog::layout(app, (width, height))
                .dialog
                .panel;
            (
                dialog.lines,
                dialog.cursor.map(|(x, y)| (x as u16, y as u16)),
            )
        } else if crate::composer::visible(app).is_some() {
            let available = top - header;
            let (mut lines, cursor) =
                crate::composer::panel(app, width, available + 7, app.presentation_time());
            lines.truncate(available);
            let start = (top - lines.len()) as u16;
            (lines, cursor.map(|(x, y)| (x, start + y)))
        } else if let Some(request) = app.collapsed_request() {
            (vec![collapsed_decision_bar(request, width)], None)
        } else {
            (Vec::new(), None)
        };
        let tray = if app.sheets.composing
            && !deciding
            && crate::composer::visible(app).is_none()
            && height >= 20
            && !app.draft.images().is_empty()
        {
            let tray_rows = if app.settings.graphics_mode() == "text" {
                1
            } else {
                crate::pictures::THUMB_ROWS + 1
            };
            top.saturating_sub(tray_rows)..top
        } else {
            top..top
        };
        Self {
            region: header..tray.start.saturating_sub(panel.len()),
            panel,
            panel_cursor,
            tray,
            area: ComposerArea {
                top: top + 2,
                left: crate::atelier::TEXT_COLUMN,
                rows,
                columns: text,
                width: text,
                viewport,
            },
            draft,
            caret,
        }
    }
}

pub(crate) fn board_rows(app: &App, size: (usize, usize)) -> std::ops::Range<usize> {
    BoardLayout::new(app, size).region
}

fn session_completions(lines: &mut [Line], app: &App, width: usize, main: usize, rule: usize) {
    let cols = if main > 2 { 1..main - 1 } else { 0..main };
    if let Some(selected) = app.slash {
        let entries = crate::slash::catalog(app);
        overlay_slash(lines, app, width, cols.clone(), rule, &entries, selected);
    }
    overlay_completion(lines, app, width, cols, rule);
}

fn board_screen(
    app: &App,
    size: (usize, usize),
    tick: usize,
) -> (Frame, Vec<crate::atelier::Hotspot>) {
    let (width, height) = size;
    let (mut lines, mut spots) = crate::atelier::top_bar(app, size, tick, None);
    let BoardLayout {
        region,
        panel,
        panel_cursor,
        tray,
        area,
        draft,
        caret,
    } = BoardLayout::new(app, size);
    let inset = crate::rail::inset(app, width);
    let deciding = matches!(app.modal, Modal::Decision);
    let starters = if !app.sheets.classic
        && panel.is_empty()
        && tray.is_empty()
        && !deciding
        && !region.is_empty()
    {
        crate::live::starters(app, width, height, region.end - 1, &mut spots)
    } else {
        None
    };
    let (mut desk, mut region_spots) = crate::sheet_view::region(
        app,
        width - inset,
        region.len() - usize::from(starters.is_some()),
        tick,
    );
    for line in &mut desk {
        shift(line, inset);
    }
    for spot in &mut region_spots {
        spot.cols.start += inset;
        spot.cols.end += inset;
    }
    spots.extend(
        region_spots
            .into_iter()
            .map(|spot| spot.shifted(region.start)),
    );
    let composing = app.sheets.composing && !deciding && crate::composer::visible(app).is_none();
    if composing {
        session_completions(&mut desk, app, width, width, region.len());
    }
    lines.extend(desk);
    lines.extend(starters);
    lines.extend(panel);
    if !tray.is_empty() {
        lines.extend(crate::image_view::tray(app, width));
    }
    let cursor = panel_cursor
        .or_else(|| composing.then(|| ((area.left + caret.0) as u16, (area.top + caret.1) as u16)));
    if !deciding || docked_composer_rows(height) > 0 {
        let mut body = vec![
            crate::undo::notice(app)
                .or_else(|| steering_notice(app))
                .map_or_else(
                    || chrome::empty(width),
                    |notice| {
                        chrome::body(&notice, chrome::INFO, crate::atelier::TEXT_COLUMN, width)
                    },
                ),
        ];
        append_draft(app, &mut body, draft, width, area.viewport);
        body.resize_with(area.rows + 1, || chrome::empty(width));
        let (sheet, sheet_spots) =
            crate::atelier::composer(app, width, body, composing, composing, false);
        spots.extend(sheet_spots.into_iter().map(|spot| spot.shifted(tray.end)));
        lines.extend(sheet);
    }
    let back = if crate::composer::worker(app) {
        field(&app.transcript.info, "parentID").map(|parent| {
            (
                "↑ parent".to_owned(),
                Some(crate::atelier::Intent::Switch(parent.to_owned())),
            )
        })
    } else {
        project_identity_label(app, width).map(|label| {
            let target = crate::composer::project_identity(app).and_then(|(_, master)| master);
            let intent = target.map_or(
                crate::atelier::Intent::Run(Command::Projects),
                crate::atelier::Intent::Switch,
            );
            (label, Some(intent))
        })
    };
    let (footer, footer_spots) = crate::atelier::footer(app, size, back);
    spots.extend(
        footer_spots
            .into_iter()
            .map(|spot| spot.shifted(lines.len())),
    );
    lines.extend(footer);
    lines.truncate(height);
    (
        Frame {
            width,
            lines,
            cursor,
        },
        spots,
    )
}

pub(crate) fn session_screen(
    app: &App,
    size: (usize, usize),
    _version: &str,
    _home: Option<&str>,
    tick: usize,
) -> (Frame, Vec<crate::atelier::Hotspot>) {
    use crate::atelier::{Hotspot, Intent};
    use crate::rail::Panel;
    let (width, height) = size;
    let (mut frame, mut spots) = session_body(app, size, tick);
    if app.sheets.view == crate::sheet::View::Board || matches!(app.modal, Modal::Decision) {
        return (frame, spots);
    }
    let top = session_header_rows(app, height);
    let end = if app.sheets.view == crate::sheet::View::Timeline {
        board_rows(app, size).end
    } else {
        height.saturating_sub(bar_rows(height))
    };
    if app.sheets.view == crate::sheet::View::Focus
        && let Some(placement) = crate::rail::placement(app, width)
    {
        let left = width - crate::rail::columns(placement, width);
        let on_left = crate::rail::docked_left(app, width);
        spots.retain(|spot| {
            !(top..end).contains(&spot.row)
                || matches!(spot.intent, Intent::RemoveSession(_))
                || if on_left {
                    spot.cols.start >= width - left
                } else {
                    spot.cols.end <= left
                }
        });
        let start = if on_left { 0 } else { left };
        let cols = width - left;
        if app.rail.tab != crate::rail::Tab::Changes {
            for (col, text, panel) in crate::rail::side::header_controls(cols) {
                spots.push(Hotspot {
                    row: top,
                    cols: start + col..start + col + terminal::cell_width(text),
                    intent: Intent::Panel(panel),
                });
            }
        } else {
            let end = start + cols;
            let edge = end.saturating_sub(4);
            spots.push(Hotspot {
                row: top,
                cols: end.saturating_sub(11).max(start)..edge,
                intent: Intent::Run(Command::Diff),
            });
            spots.push(Hotspot {
                row: top,
                cols: edge..end,
                intent: Intent::Panel(Panel::Evidence),
            });
        }
        if frame
            .cursor
            .is_some_and(|(x, _)| (start..start + cols).contains(&usize::from(x)))
        {
            frame.cursor = None;
        }
    }
    let cols = crate::rail::sessions_width(app, width);
    if cols > 0 && top < end {
        spots.retain(|spot| !(top..end).contains(&spot.row) || spot.cols.start >= cols);
        let sessions = crate::rail::sessions(app, cols, end - top, top, &mut spots);
        for (line, panel) in frame.lines[top..end].iter_mut().zip(sessions) {
            let mut spans = panel.spans;
            spans.extend(terminal::cells(line, width).into_iter().skip(cols));
            line.text = spans.iter().map(|(_, s)| s.as_str()).collect();
            line.spans = spans;
            line.links.retain(|link| link.cols.start >= cols);
            line.images.retain(|slice| usize::from(slice.col) >= cols);
        }
        if let Some(state) = &app.rail.sessions
            && state.focused
        {
            frame.cursor = Some((
                (3 + terminal::cell_width(&state.search)).min(cols.saturating_sub(2)) as u16,
                (top + 1) as u16,
            ));
        }
    }
    if let Some(right) = app.rail.menu {
        let menu = width.saturating_sub(20);
        spots.clear();
        frame.cursor = None;
        for (i, (text, panel)) in [
            ("Sessions", Panel::Sessions),
            (
                if app.sheets.view == crate::sheet::View::Timeline {
                    "Inspector"
                } else {
                    "Changes"
                },
                Panel::Evidence,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let row = top + i;
            let selected = right == (i == 1);
            let mark = if selected { "▌" } else { " " };
            let binding = if i == 0 {
                "panel_sessions"
            } else {
                "panel_evidence"
            };
            let hint = app.keymap.label(binding, true).unwrap_or_default();
            let label = terminal::trim_cells(&format!("{mark} {text:<11}{hint}"), 20);
            let padding = " ".repeat(20 - terminal::cell_width(&label));
            frame.lines[row] = crate::atelier::overlay(
                &frame.lines[row],
                width,
                menu,
                &format!("{label}{padding}"),
                crate::dialog::style(
                    if selected { chrome::INFO } else { chrome::TEXT },
                    if selected {
                        chrome::RAISED
                    } else {
                        crate::dialog::PANEL
                    },
                    selected,
                ),
            );
            spots.push(Hotspot {
                row,
                cols: menu..width,
                intent: Intent::Panel(panel),
            });
        }
    }
    (frame, spots)
}

fn session_body(
    app: &App,
    size: (usize, usize),
    tick: usize,
) -> (Frame, Vec<crate::atelier::Hotspot>) {
    let (width, height) = size;
    if app.sheets.view != crate::sheet::View::Focus {
        return board_screen(app, size, tick);
    }
    let (mut lines, mut spots) = crate::atelier::top_bar(app, size, tick, None);
    let decision =
        decision_dock(app, size).map(|_| crate::review_dialog::layout(app, size).dialog.panel);
    let deciding = decision.is_some();
    let layout = SessionGeometry::new(app, size);
    let chat = layout.chat_rows();
    let first = layout.draft_start();
    let SessionGeometry {
        compact,
        top_padding,
        header_rows,
        sibling_rows,
        placement,
        rail_cols,
        main,
        text_width,
        draft_width: _,
        viewport,
        content_width,
        draft,
        ghost,
        caret,
        picker,
        live_rows,
        live_spots,
        picker_caret,
        economics,
        find,
        tray: _,
        rule,
        dock: dock_rows,
        body_rows,
        footer_start,
    } = layout;
    if sibling_rows > 0 {
        lines.push(Line::new("", Ink::Normal));
        lines.push(chrome::body(
            &crate::composer::siblings(app, text_width).unwrap_or_default(),
            chrome::TEXT,
            3,
            main,
        ));
        lines.push(Line::new("", Ink::Normal));
    }
    let mut back = btw_back_label(app, width).or_else(|| project_identity_label(app, width));
    if width >= 200
        && let Some(speed) = crate::composer::worker_speed(app)
    {
        back = Some(match back {
            Some(label) => format!("{label}  ·  {speed}"),
            None => speed,
        });
    }
    let back_intent = if btw_back_label(app, width).is_some() {
        field(&app.transcript.info, "parentID")
            .map(|parent| crate::atelier::Intent::Switch(parent.to_owned()))
    } else {
        crate::composer::project_identity(app).map(|(_, master)| {
            master.map_or(
                crate::atelier::Intent::Run(Command::Projects),
                crate::atelier::Intent::Switch,
            )
        })
    };
    let (mut footer, footer_spots) =
        crate::atelier::footer(app, size, back.map(|label| (label, back_intent)));
    spots.extend(
        footer_spots
            .into_iter()
            .map(|spot| spot.shifted(height - bar_rows(height))),
    );
    let answer = (!deciding).then(|| app.answer_question()).flatten();
    let question = (!deciding).then(|| answer.clone()).flatten();
    let question_lines = question.as_ref().map_or_else(Vec::new, |question| {
        child_question_lines(app, question, main, chat, answer.is_some())
    });
    let chat = if crate::composer::worker(app) && answer.is_some() {
        0
    } else {
        chat.saturating_sub(question_lines.len())
    };
    let all = transcript(app, content_width);
    let start = transcript_start(app, &all, chat);
    let total = all.len;
    let shown = all
        .visible(start, chat)
        .map(|mut line| {
            if line.spans.is_empty() {
                line.text = format!(
                    "   {}",
                    terminal::trim_cells(&terminal::safe(&line.text), content_width)
                );
            }
            line
        })
        .collect::<Vec<_>>();
    let spine_start = lines.len();
    lines.extend(shown);
    let content_end = rule.saturating_sub(dock_rows);
    while lines.len() + picker.len() + question_lines.len() < content_end {
        lines.push(chrome::empty(main));
    }
    let transcript_end = lines.len();
    if app.settings.scrollbar() && app.id.is_some() {
        let start_row = header_rows + sibling_rows;
        let end = (start_row + chat).min(lines.len());
        scrollbar(
            &mut lines[start_row..end],
            main,
            main.saturating_sub(3),
            total,
            start,
        );
    }
    let room = content_end.saturating_sub(lines.len());
    let has_question = !question_lines.is_empty();
    let picker_start = lines.len() + question_lines.len();
    spots.extend(
        live_spots
            .into_iter()
            .map(|spot| spot.shifted(picker_start))
            .filter(|spot| spot.row < content_end),
    );
    let project_caret = picker_caret.and_then(|(column, row)| {
        let row = picker_start + usize::from(row);
        (row < rule).then_some((column, row as u16))
    });
    lines.extend(question_lines.into_iter().chain(picker).take(room));
    let offset = track(app, width).start;
    if width >= crate::spine::MIN_WIDTH {
        let spine_end = transcript_end + if has_question { 0 } else { live_rows.min(room) };
        let gate = deciding || answer.is_some() || app.collapsed_request().is_some();
        if start > 0
            && (app.transcript.running || gate)
            && offset == 0
            && spine_start == header_rows
            && header_rows > bar_rows(height)
            && lines[spine_start..transcript_end]
                .first()
                .is_some_and(|line| line.node.is_some())
        {
            crate::spine::put(
                &mut lines[header_rows - 1],
                width,
                &[(
                    1,
                    "│",
                    crate::dialog::style(chrome::SEPARATOR, chrome::BAND, false),
                )],
            );
        }
        crate::spine::paint(
            &mut lines[spine_start..spine_end],
            main,
            &crate::spine::Spine {
                more_above: start > 0,
                running: app.transcript.running,
                gate,
                at_end: start + chat >= total,
                pulse: crate::sheet_view::Pulse::of(app),
                hues: std::array::from_fn(|index| crate::ink::hue(app, index)),
            },
        );
    }
    let decision_cursor = decision.as_ref().and_then(|panel| panel.cursor);
    if let Some(panel) = decision {
        lines.extend(panel.lines);
    }
    if !deciding || docked_composer_rows(height) > 0 {
        let mut body: Vec<Line> = Vec::new();
        if !economics.is_empty() {
            body.extend(economics.iter().map(|line| {
                chrome::body(
                    &line.text,
                    match line.ink {
                        Ink::Primary => chrome::INFO,
                        Ink::Subdued => chrome::SUBDUED,
                        _ => chrome::TEXT,
                    },
                    crate::atelier::TEXT_COLUMN,
                    main,
                )
            }));
        } else {
            if top_padding {
                body.push(if app.clipboard_notice.is_some() {
                    clipboard_notice(app, main)
                } else if let Some(notice) = crate::undo::notice(app) {
                    chrome::body(&notice, chrome::INFO, crate::atelier::TEXT_COLUMN, main)
                } else if let Some(editor) = app
                    .offered_editor_selection()
                    .filter(|_| !crate::composer::worker(app) && answer.is_none())
                {
                    chrome::body(
                        &format!(
                            "Editor: {} · {}",
                            editor["filePath"].as_str().unwrap_or_default(),
                            if app.editor_sent { "sent" } else { "pending" }
                        ),
                        chrome::PLACEHOLDER,
                        crate::atelier::TEXT_COLUMN,
                        main,
                    )
                } else {
                    chrome::empty(main)
                });
            }
            if app.child_answer_submitted() && app.child_answer.text().is_empty() {
                body.push(chrome::body(
                    "Answer accepted",
                    chrome::PLACEHOLDER,
                    crate::atelier::TEXT_COLUMN,
                    main,
                ));
            } else if answer.is_some() && app.child_answer.text().is_empty() {
                body.push(chrome::body(
                    "Enter answer",
                    chrome::PLACEHOLDER,
                    crate::atelier::TEXT_COLUMN,
                    main,
                ));
            } else if answer.is_some() {
                for text in draft {
                    body.push(chrome::body(
                        &text,
                        chrome::DRAFT,
                        crate::atelier::TEXT_COLUMN,
                        main,
                    ));
                }
            } else if crate::composer::worker(app) {
                body.push(chrome::empty(main));
            } else if ghost {
                for text in draft {
                    body.push(chrome::body(
                        &text,
                        chrome::PLACEHOLDER,
                        crate::atelier::TEXT_COLUMN,
                        main,
                    ));
                }
            } else {
                append_draft(app, &mut body, draft, main, viewport);
            }
        }
        body.resize_with(body_rows, || chrome::empty(main));
        let (sheet, sheet_spots) =
            crate::atelier::composer(app, main, body, !deciding, !deciding, compact);
        spots.extend(sheet_spots.into_iter().map(|spot| spot.shifted(rule)));
        lines.extend(sheet);
    }
    while lines.len() < footer_start {
        lines.push(chrome::empty(main));
    }
    lines.truncate(footer_start.max(header_rows));
    if !deciding {
        session_completions(&mut lines, app, main, main, rule);
    }
    for line in &mut lines[header_rows..footer_start] {
        shift(line, offset);
    }
    for spot in spots
        .iter_mut()
        .filter(|spot| (header_rows..footer_start).contains(&spot.row))
    {
        spot.cols.start += offset;
        spot.cols.end += offset;
    }
    if let Some(placement) = placement {
        let rows = footer_start.saturating_sub(header_rows);
        let rail = crate::rail::render(app, rail_cols, crate::rail::width(width), rows);
        if app.rail.tab == crate::rail::Tab::Sessions
            && let Some(column) = crate::rail::side::remove_column(rail_cols)
        {
            let start = if crate::rail::docked_left(app, width) {
                0
            } else {
                width - rail_cols
            };
            for (row, target) in rail.targets {
                if let crate::rail::Target::Child(id) = target {
                    spots.push(crate::atelier::Hotspot {
                        row: header_rows + row,
                        cols: start + column.start..start + column.end,
                        intent: crate::atelier::Intent::RemoveSession(id),
                    });
                }
            }
        }
        for (index, rail_line) in rail.lines.into_iter().enumerate() {
            if deciding
                && placement == crate::rail::Placement::Overlay
                && header_rows + index >= rule
            {
                break;
            }
            let line = &mut lines[header_rows + index];
            *line = match placement {
                crate::rail::Placement::Docked if crate::rail::docked_left(app, width) => {
                    crate::rail::join_left(line, rail_line, width, rail_cols)
                }
                crate::rail::Placement::Docked => {
                    crate::rail::join(line.clone(), rail_line, width - rail_cols)
                }
                crate::rail::Placement::Overlay => {
                    crate::rail::cover(line, width, rail_line, rail_cols)
                }
            };
        }
    }
    if app.slash.is_none() && matches!(app.modal, Modal::None) && !crate::actions::engaged(app) {
        fill_frontend_app_bottom(app, &mut footer[..1], width);
    }
    lines.extend(footer);
    lines.truncate(height);
    if deciding {
        spots.retain(|spot| spot.row < header_rows || spot.row >= rule);
        return (
            Frame {
                width,
                lines,
                cursor: decision_cursor.map(|(x, y)| (x as u16, y as u16)),
            },
            spots,
        );
    }

    if let Some((bar, column)) = find {
        let row = rule.saturating_sub(bar.len()).min(height.saturating_sub(1));
        return (
            Frame {
                width,
                lines,
                cursor: Some((
                    (column + offset).min(width.saturating_sub(1)) as u16,
                    row as u16,
                )),
            },
            spots,
        );
    }
    (
        Frame {
            width,
            lines,
            cursor: project_caret
                .map(|(x, y)| (x + offset as u16, y))
                .or_else(|| {
                    ((!crate::composer::worker(app) || answer.is_some())
                        && (!app.child_answer_submitted() || !app.child_answer.text().is_empty())
                        && first + caret.1 < footer_start)
                        .then(|| {
                            (
                                (offset + crate::atelier::TEXT_COLUMN + caret.0)
                                    .min(width.saturating_sub(1))
                                    as u16,
                                (first + caret.1).min(height.saturating_sub(1)) as u16,
                            )
                        })
                }),
        },
        spots,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{compare, encode, fixture};
    use serde_json::json;

    #[test]
    fn quit_confirmation_uses_the_toast_without_replacing_the_footer() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Home,
        );
        app.online = true;
        app.fresh = true;
        let size = (100, 30);
        let baseline = frame(&app, size);
        assert_eq!(app.probe(terminal::Key::CtrlCPress, size), "none");
        let actual = frame(&app, size);
        assert_eq!(
            actual.lines.last().unwrap().text,
            baseline.lines.last().unwrap().text
        );
        assert_eq!(actual.cursor, baseline.cursor);
        assert!(
            actual
                .lines
                .iter()
                .any(|line| line.text.contains("Press Ctrl+C again to quit"))
        );
        assert!(
            actual
                .lines
                .iter()
                .any(|line| line.text.contains("! Warning"))
        );
        assert_eq!(app.probe(terminal::Key::Char('x'), size), "none");
        assert!(
            frame(&app, size)
                .lines
                .iter()
                .all(|line| !line.text.contains("Press Ctrl+C again to quit"))
        );
    }

    #[test]
    fn warning_toast_does_not_overpaint_visible_modals_and_returns_on_close() {
        let title = "Model selection needs attention";
        let message = "The selected model or effort is unavailable in the current catalog. Refresh the catalog or choose an available model and effort; draft retained.";
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Home,
        );
        app.online = true;
        app.fresh = true;
        crate::actions::toast(
            &mut app,
            crate::actions::Variant::Warning,
            Some(title),
            message,
            5_000,
        );
        let render = |app: &App, size: (usize, usize)| {
            frame(app, size)
                .lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        };

        for size in [(140, 42), (80, 24)] {
            app.modal = Modal::None;
            let baseline = render(&app, size);
            assert!(
                baseline.contains(title),
                "warning toast must appear when no modal is open at {size:?}"
            );

            app.modal = Modal::Commands(crate::dialog::Select::default());
            let with_commands = render(&app, size);
            assert!(
                with_commands.contains("Commands"),
                "Commands modal must render at {size:?}"
            );
            assert!(
                !with_commands.contains(title) && !with_commands.contains("! Warning"),
                "warning toast must not overpaint Commands modal at {size:?}:\n{with_commands}"
            );
            let toast = app
                .actions
                .toast
                .as_ref()
                .expect("warning toast must be preserved while modal is open");
            assert_eq!(toast.variant, crate::actions::Variant::Warning);
            assert_eq!(toast.title.as_deref(), Some(title));
            assert_eq!(toast.message, message);

            app.modal = Modal::None;
            let after_close = render(&app, size);
            assert!(
                after_close.contains(title),
                "preserved warning toast must appear again after closing Commands modal at {size:?}"
            );
        }

        crate::actions::open(&mut app, crate::actions::Form::Rename, "Sample");
        let with_prompt = render(&app, (80, 24));
        assert!(
            !with_prompt.contains(title) && !with_prompt.contains("! Warning"),
            "warning toast must not overpaint action prompt overlay:\n{with_prompt}"
        );
        app.actions.prompt = None;
        assert!(
            render(&app, (80, 24)).contains(title),
            "preserved warning toast must appear again after closing prompt overlay"
        );
    }

    #[test]
    fn autonomous_panel_centers_reference_cells_and_keeps_home() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Home,
        );
        app.online = true;
        app.fresh = true;
        app.home_autonomy = json!({"permissions":"auto","guardrails":"manual","answers":"auto"});
        app.autonomy_defaults =
            json!({"permissions":"manual","guardrails":"manual","answers":"manual"});
        for (size, expected) in [
            ((120, 36), (11, 12, 98, 13)),
            ((80, 20), (1, 4, 78, 13)),
            ((60, 12), (1, 1, 58, 10)),
        ] {
            app.modal = Modal::None;
            let home = frame(&app, size);
            app.modal = Modal::Approval(0);
            assert_eq!(legacy_dialog_geometry(&app, size), Some(expected));
            let (x, y, width, _) = expected;
            let dialog = approval_dialog(&app, 0, size);
            let display_row = |label: &str| {
                dialog
                    .panel
                    .lines
                    .iter()
                    .position(|line| line.text.contains(label))
                    .unwrap()
            };
            let heading = display_row("Autonomous");
            let permissions = display_row("Permissions");
            let guardrails = display_row("Guardrails");
            let answers = display_row("Answers");
            let execution = display_row("Execution");
            assert_eq!(dialog.panel.lines[heading].text.find("Autonomous"), Some(3));
            assert!(
                dialog.panel.lines[execution]
                    .text
                    .trim_end()
                    .ends_with("Sandboxed")
            );
            assert!(
                dialog.panel.lines[permissions]
                    .text
                    .starts_with(" ▌    Permissions Default: Manual")
            );
            assert_eq!(
                dialog.panel.lines[permissions]
                    .text
                    .trim_end()
                    .strip_suffix("Auto")
                    .unwrap()
                    .trim_end(),
                " ▌    Permissions Default: Manual"
            );
            assert!(
                dialog.panel.lines[guardrails]
                    .text
                    .trim_end()
                    .ends_with("Manual")
            );
            assert!(
                dialog.panel.lines[answers]
                    .text
                    .trim_end()
                    .ends_with("Auto")
            );
            let band = terminal::cells(&dialog.panel.lines[permissions], width);
            assert!(
                band.iter()
                    .all(|(style, _)| style.background_color == Some(crate::dialog::SELECTED))
            );
            assert!(legacy_dialog_close_hit(
                &app,
                size,
                y + heading,
                x + width - 7
            ));
            assert_eq!(
                legacy_dialog_index(&app, size, y + guardrails, x + 6),
                Some(1)
            );
            assert!(
                dialog
                    .panel
                    .lines
                    .iter()
                    .any(|line| line.text.contains("1 all Manual · 2 all Auto"))
            );
            let overlay = frame(&app, size);
            assert_eq!(
                overlay.lines[0].text.trim_end(),
                home.lines[0].text.trim_end()
            );
            assert!(overlay.cursor.is_none());
        }
    }

    #[test]
    fn compact_autonomous_inherited_details_have_no_option_hit() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_fixture".into()),
        );
        app.modal = Modal::Approval(0);
        app.autonomy = json!({
            "permissions":"manual",
            "effective":{"permissions":"auto","inherited":{"permissions":"ses_parent"}}
        });
        let dialog = approval_dialog(&app, 0, (120, 36));
        let detail = dialog
            .panel
            .lines
            .iter()
            .position(|line| line.text.contains("Inherited from ses_parent"))
            .unwrap();
        let row = dialog.panel.y + detail;
        let col = dialog.panel.x + 6;
        assert_eq!(legacy_dialog_index(&app, (120, 36), row, col), None);
        assert_eq!(legacy_dialog_index(&app, (120, 36), row + 1, col), Some(1));
    }

    #[test]
    fn compact_help_scrolls_to_the_last_shortcut_at_small_height() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Home,
        );
        let size = (80, 9);
        app.online = true;
        app.fresh = true;
        app.modal = Modal::Help;
        let limit = text_dialog_scroll_limit(&app, size);
        assert!(limit > 0);
        app.text_dialog_scroll = limit;
        let view = frame(&app, size);
        assert!(
            view.lines
                .iter()
                .any(|line| line.text.contains("/discard-send"))
        );
        assert!(view.cursor.is_none());
    }

    #[test]
    fn worker_economics_occupies_composer_below_rule() {
        let mut app = crate::browse::sample();
        app.transcript.info =
            json!({"id":"child","parentID":"parent","agent":"worker","cost":1.25});
        app.diagnostics = Some(json!({"context":{"total":500000,"limit":1000000}}));
        let size = (110, 40);
        let rule = SessionGeometry::new(&app, size).rule;
        let rendered = frame(&app, size);
        let row = rendered
            .lines
            .iter()
            .position(|line| line.text.contains("SUBAGENT ECONOMICS"))
            .unwrap();
        assert!(row > rule);
        assert!(
            rendered
                .lines
                .iter()
                .any(|line| line.text.contains("500k / 1M"))
        );
    }

    #[test]
    fn worker_economics_has_compact_composer_spacing() {
        let mut app = crate::browse::sample();
        app.transcript.info =
            json!({"id":"child","parentID":"parent","agent":"worker","cost":1.25});
        app.diagnostics = Some(json!({"context":{"total":500000,"limit":1000000}}));
        for size in [(110, 40), (48, 24)] {
            let layout = SessionGeometry::new(&app, size);
            let frame = frame(&app, size);
            let value = frame
                .lines
                .iter()
                .position(|line| line.text.contains("500k / 1M"))
                .unwrap();
            assert!(
                layout.footer_start.saturating_sub(value + 1) <= 3,
                "{size:?} value={value} footer={}",
                layout.footer_start
            );
            assert_eq!(
                terminal::cells(&frame.lines[value], size.0)[crate::atelier::TEXT_COLUMN].1,
                "5"
            );
        }
    }

    #[test]
    fn twenty_thousand_resident_recall_receipts_keep_their_places_without_slowing_a_frame() {
        let receipt = |id: String, created: u64, message: Option<&str>| {
            let mut entry = json!({"id":id,"type":"recall","created":created,"time":{"created":created},"data":{"key":id,"trigger":"prompt","methods":["bm25"],"outcome":"injected","items":[{"kind":"memory","id":"facts/one","stage":"injected","method":"bm25","source":{"id":"seed","revision":"1"}}],"elapsedMs":3,"injectedTokens":12}});
            if let Some(message) = message {
                entry["cue"] = json!({"messageID":message});
            }
            entry
        };
        let user = |id: &str, created: u64| json!({"id":id,"type":"user","text":id,"time":{"created":created,"consumed":created}});
        let mut app = crate::browse::sample();
        app.changes.clear();
        app.transcript.messages = vec![user("first", 10), user("second", 30)];
        app.recall.entries = vec![
            receipt("before".into(), 5, None),
            receipt("linked".into(), 15, Some("first")),
            receipt("between".into(), 20, None),
            receipt("after".into(), 40, None),
            receipt("late_link".into(), 50, Some("first")),
        ];
        let order = transcript(&app, 90)
            .blocks
            .iter()
            .map(|block| block.id.to_string())
            .filter(|id| {
                [
                    "before",
                    "first",
                    "linked",
                    "late_link",
                    "between",
                    "second",
                    "after",
                ]
                .contains(&id.as_str())
            })
            .collect::<Vec<_>>();
        assert_eq!(
            order,
            ["first", "linked", "late_link", "between", "second", "after"]
        );

        app.transcript.messages = (0..200)
            .map(|index| user(&format!("m{index}"), index * 100 + 1))
            .collect();
        app.recall.entries = (0..20_000)
            .map(|index| {
                let linked = (index % 100 == 50).then(|| format!("m{}", index / 100));
                receipt(format!("r{index}"), index + 2, linked.as_deref())
            })
            .collect();
        let started = std::time::Instant::now();
        let layout = transcript(&app, 90);
        let elapsed = started.elapsed();
        assert!(layout.blocks.iter().any(|block| block.id == "r19999"));
        assert!(
            elapsed < std::time::Duration::from_secs(1),
            "frame took {elapsed:?}"
        );
    }

    #[test]
    fn recall_needs_resident_messages_before_rendering() {
        let mut app = crate::browse::sample();
        app.transcript.messages.clear();
        app.recall.event(&json!({"id":"old","type":"session.recall.recorded","created":2,"data":{"key":"old","trigger":"prompt","methods":["bm25"],"outcome":"injected","items":[{"kind":"memory","id":"guide","stage":"injected","method":"bm25","source":{"id":"fixture","revision":"r1"}}],"elapsedMs":2,"injectedTokens":9}}));
        let layout = transcript(&app, 90);
        assert!(layout.blocks.iter().all(|block| block.id != "old"));
    }

    #[test]
    fn automatic_skill_recall_replaces_only_its_activation_row() {
        let mut app = crate::browse::sample();
        app.transcript.messages = vec![
            json!({"id":"prompt","type":"user","text":"hello","time":{"created":1,"consumed":1}}),
            json!({"id":"auto","type":"skill","skill":"review","name":"Review from recall","text":"Instructions","time":{"created":2}}),
            json!({"id":"explicit","type":"skill","skill":"review","name":"Explicit review","text":"Instructions","time":{"created":4}}),
            json!({"id":"failed","type":"assistant","time":{"created":5},"content":[{"type":"tool","id":"t","name":"skill","state":{"status":"error","input":{"id":"review"},"error":{"message":"denied"}}}]}),
        ];
        let visible = |app: &_| {
            let layout = transcript(app, 105);
            layout.visible(0, layout.len).collect::<Vec<_>>()
        };
        assert!(
            visible(&app)
                .iter()
                .any(|line| line.text.contains("Review from recall"))
        );
        app.recall.event(&json!({"id":"cue-event","type":"session.cue.detected","created":1,"data":{"cueID":"cue","kind":"path","messageID":"prompt"}}));
        app.recall.event(&json!({"id":"receipt","type":"session.recall.recorded","created":3,"data":{"key":"receipt","trigger":"cue","cueID":"cue","methods":["cue"],"outcome":"injected","items":[{"kind":"skill","id":"review","stage":"injected","method":"cue","source":{"id":"review","revision":"r1"},"activationMessageID":"auto"}],"elapsedMs":2,"injectedTokens":9}}));
        app.recall.event(&json!({"id":"memory","type":"session.recall.recorded","created":5,"data":{"key":"memory","trigger":"prompt","methods":["bm25"],"outcome":"injected","items":[{"kind":"memory","id":"guide","stage":"injected","method":"bm25","source":{"id":"guide","revision":"r1"}}],"elapsedMs":3,"injectedTokens":4}}));
        let toggle = Hit::Toggle {
            message: "receipt".into(),
            part: "recall".into(),
            target: "recall".into(),
        };
        let lines = visible(&app);
        let receipt = lines
            .iter()
            .find(|line| line.hit.as_ref() == Some(&toggle))
            .unwrap();
        assert!(receipt.text.contains("Recalled 1 skill: review"));
        assert!(receipt.text.contains("2 ms") && receipt.text.contains("9 tokens"));
        assert!(
            !lines
                .iter()
                .any(|line| line.text.contains("Review from recall"))
        );
        assert!(
            lines
                .iter()
                .any(|line| line.text.contains("Explicit review") && line.text.contains("Loaded"))
        );
        assert!(
            lines
                .iter()
                .any(|line| line.text.contains("review") && line.text.contains("failed"))
        );
        assert!(
            lines
                .iter()
                .any(|line| line.text.contains("Recalled 1 memory: guide"))
        );

        app.expanded_changes.insert(toggle);
        app.transcript.messages.remove(0);
        let lines = visible(&app);
        assert!(
            lines
                .iter()
                .any(|line| line.text.contains("Recalled 1 skill: review"))
        );
        assert!(lines.iter().any(|line| line.text.contains("r1")));
        assert!(
            !lines
                .iter()
                .any(|line| line.text.contains("Review from recall"))
        );
        app.transcript.messages.remove(0);
        assert!(
            !visible(&app)
                .iter()
                .any(|line| line.text.contains("Recalled 1 skill: review"))
        );
    }

    #[test]
    fn focus_separates_prompts_from_preceding_content() {
        let mut app = crate::browse::sample();
        app.transcript.running = true;
        let prompt = json!({"id":"next","type":"user","text":"Next prompt","time":{"created":3,"consumed":4}});
        for width in [80, 140, 80] {
            app.transcript.messages = vec![prompt.clone()];
            let rows = |app: &App| {
                let layout = transcript(app, width);
                layout.visible(0, layout.len).collect::<Vec<_>>()
            };
            assert!(rows(&app)[0].text.trim_end().ends_with('┐'));
            for text in ["Previous reply", "```rust\nlet n = 1;\n```"] {
                app.transcript.messages = vec![
                    json!({"id":"reply","type":"assistant","time":{"created":1},"content":[{"type":"text","text":text}]}),
                    prompt.clone(),
                ];
                let lines = rows(&app);
                let top = lines
                    .iter()
                    .position(|line| line.text.trim_end().ends_with('┐'))
                    .unwrap();
                assert!(lines[top - 1].blank(), "expected a gap after {text}");
                assert!(!lines[top - 2].blank());
                assert_eq!(lines[top - 1].selectable, terminal::SelectionArea::None);
                assert!(lines[top - 1].spans.is_empty());
                assert!(lines[top + 1].text.contains("Next prompt"));
                assert!(lines[top + 3].text.trim_end().ends_with('✓'));
            }
        }
    }

    #[test]
    fn wrapped_user_selection_excludes_bubble_decoration() {
        let mut app = crate::browse::sample();
        let source = "Literal │ ─ ╭ 😀 text followed by enough words to wrap across the user bubble boundary.";
        app.transcript.messages = vec![
            json!({"id":"user","type":"user","text":source,"time":{"created":1,"consumed":1}}),
        ];
        let frame = frame(&app, (70, 30));
        let top = frame
            .lines
            .iter()
            .enumerate()
            .skip(bar_rows(30))
            .find(|(_, line)| line.text.contains('┐'))
            .unwrap()
            .0;
        let bottom = frame
            .lines
            .iter()
            .enumerate()
            .skip(top + 1)
            .find(|(_, line)| line.text.contains('┘'))
            .unwrap()
            .0;
        assert!(bottom >= top + 2);
        let mut selection = crate::text_selection::Selection::new(frame.clone(), top, 0, false);
        let mut hover = frame.clone();
        selection.highlight(&mut hover);
        assert_eq!(hover, frame);
        selection.update(bottom, 69);
        let copy = selection.text();
        assert_eq!(copy.lines().collect::<Vec<_>>().join(" "), source);
        let mut painted = frame.clone();
        selection.highlight(&mut painted);
        let buffer = &crate::testing::draw(&painted, false);
        let top_cells = terminal::cells(&frame.lines[top], 70);
        let left = top_cells
            .iter()
            .position(|(style, _)| {
                style.background_color == Some(crate::ink::token(&app, crate::message::PROMPT))
            })
            .unwrap();
        let right = top_cells
            .iter()
            .position(|(_, glyph)| glyph == "┐")
            .unwrap();
        for (row, line) in painted.lines.iter().enumerate().take(bottom + 1).skip(top) {
            let cells = terminal::cells(line, 70);
            for (index, (style, _)) in cells.iter().enumerate() {
                if row == bottom || index <= left + 1 || index >= right - 1 {
                    assert_ne!(style.background_color, Some(crate::style::Color::DarkGrey));
                    assert_ne!(
                        buffer.cell((index as u16, row as u16)).unwrap().bg,
                        iocraft::Color::DarkGrey
                    );
                }
            }
        }
    }

    #[test]
    fn recall_and_neighboring_tool_share_activity_spacing() {
        let mut app = crate::browse::sample();
        app.transcript.messages = vec![
            json!({"id":"prompt","type":"user","text":"hello","time":{"created":1,"consumed":1}}),
            json!({"id":"tool","type":"assistant","time":{"created":3},"content":[{"type":"tool","id":"t","name":"skill","state":{"status":"completed","input":{"id":"rust-developer"}}}]}),
        ];
        app.recall.event(&json!({"id":"recall","type":"session.recall.recorded","created":2,"data":{"key":"recall","trigger":"prompt","methods":["bm25"],"outcome":"injected","items":[{"kind":"memory","id":"guide","stage":"injected","method":"bm25","source":{"id":"fixture","revision":"r1"}}],"elapsedMs":2,"injectedTokens":9}}));
        let layout = transcript(&app, 90);
        let lines = layout.visible(0, layout.len).collect::<Vec<_>>();
        let row = lines
            .iter()
            .position(|line| line.text.contains("Recalled 1 memory"))
            .unwrap();
        assert!(lines[row - 2].text.trim().is_empty());
        assert!(lines[row - 1].text.contains('─'));
        assert!(lines[row + 1].text.contains('─'));
        assert!(lines[row + 2].text.trim().is_empty());
        let screen = terminal::Frame {
            width: 96,
            lines,
            cursor: None,
        };
        let buffer = &crate::testing::draw(&screen, true);
        let rule = |y: usize| {
            (0..96)
                .filter(|&x| buffer.cell((x, y as u16)).unwrap().symbol() == "─")
                .count()
        };
        assert_eq!(rule(row - 1), rule(row + 1));
        assert!(rule(row - 1) > 80);
    }

    #[test]
    fn image_only_pending_prompt_does_not_expose_old_recall() {
        let mut app = crate::browse::sample();
        app.transcript.messages = vec![
            json!({"id":"checkpoint","type":"synthetic","metadata":{"compactionCheckpoint":{}},"time":{"created":1}}),
        ];
        let file = json!({"name":"clipboard.png","mime":"image/png","mention":{"start":0,"end":9,"text":"[Image 1]"},"content":{"type":"managed","digest":"synthetic"}});
        app.transcript.pending = vec![
            json!({"id":"msg_image", "type":"user", "data":{"text":"[Image 1]", "files":[file.clone()]}}),
        ];
        for i in 0..6 {
            app.recall.event(&json!({"id":format!("old{i}"),"type":"session.recall.recorded","created":2+i,"data":{"key":format!("old{i}"),"trigger":"prompt","methods":["bm25"],"outcome":"injected","items":[{"kind":"memory","id":"guide","stage":"injected","method":"bm25","source":{"id":"fixture","revision":"r1"}}],"elapsedMs":2,"injectedTokens":9}}));
        }
        for settled in [false, true] {
            if settled {
                app.transcript.pending.clear();
                app.transcript.messages.push(json!({"id":"msg_image","type":"user","text":"[Image 1]","files":[file.clone()],"time":{"created":20,"consumed":21}}));
            }
            let layout = transcript(&app, 90);
            assert!(
                layout
                    .blocks
                    .iter()
                    .all(|block| !block.id.starts_with("old"))
            );
            let image = layout
                .blocks
                .iter()
                .find(|block| block.id == "msg_image")
                .unwrap();
            let line = image
                .rows()
                .iter()
                .find(|line| line.text.contains("[Image 1]"))
                .unwrap();
            let cells = terminal::cells(line, 100);
            let token = cells
                .windows(9)
                .find(|cells| {
                    cells.iter().map(|cell| cell.1.as_str()).collect::<String>() == "[Image 1]"
                })
                .unwrap();
            assert!(
                token
                    .iter()
                    .all(|cell| cell.0.foreground_color == Some(chrome::INFO))
            );
            assert!(
                image
                    .rows()
                    .iter()
                    .any(|line| line.text.contains("clipboard.png"))
            );
        }
    }

    #[test]
    fn composer_clipboard_cells_respect_token_ranges_and_selection() {
        let mut app = crate::browse::sample();
        app.draft.clear();
        app.draft.insert("[Image 1] ");
        app.draft.attach(vec![crate::clipboard::File {
            name: "clipboard.png".into(),
            mime: "image/png",
            bytes: vec![1],
        }]);
        let (rows, _) = app.draft.view(50, 4);
        let mut line = Line::new(rows[0].clone(), Ink::Composer);
        highlight_clipboard(&mut line, app.draft.clipboard_columns(0, 50, 4), 0, 50);
        let cells = terminal::cells(&line, 50);
        assert_ne!(cells[0].0.foreground_color, Some(chrome::INFO));
        let start = cells
            .iter()
            .position(|cell| cell.0.foreground_color == Some(chrome::INFO))
            .unwrap();
        assert_eq!(
            cells[start..start + 9]
                .iter()
                .map(|cell| cell.1.as_str())
                .collect::<String>(),
            "[Image 1]"
        );
        highlight_draft_selection(&mut line, Some(start..start + 9), &rows[0], 0, 50);
        assert_eq!(
            terminal::cells(&line, 50)[start].0.foreground_color,
            Some(crate::dialog::FOCUSED_TEXT)
        );
    }

    #[test]
    fn skill_mentions_use_reference_ink_and_copy_literal_text() {
        let painted = |frame: &Frame, row: usize, col: usize| {
            let buffer = crate::testing::grid(frame);
            let cell = &buffer[(col as u16, row as u16)];
            assert_eq!(cell.symbol(), "★");
            assert_eq!(cell.fg, crate::testing::rgb(chrome::INFO));
        };
        let mut app = crate::browse::sample();
        app.skill_catalog = vec![json!({"id":"ycoding","name":"YCoding"})];
        app.draft.clear();
        app.draft.insert("$ycoding $HOME $20");
        let size = (100, 30);
        let frame = super::frame(&app, size);
        let (row, col) = frame
            .lines
            .iter()
            .enumerate()
            .find_map(|(row, line)| {
                let cells = terminal::cells(line, size.0);
                cells
                    .windows(8)
                    .position(|cells| {
                        cells.iter().map(|cell| cell.1.as_str()).collect::<String>() == "★ycoding"
                    })
                    .map(|col| (row, col))
            })
            .expect("highlighted composer skill");
        let cells = terminal::cells(&frame.lines[row], size.0);
        assert!(
            cells[col..col + 8]
                .iter()
                .all(|cell| cell.0.foreground_color == Some(chrome::INFO))
        );
        painted(&frame, row, col);
        assert_eq!(app.draft.text(), "$ycoding $HOME $20");
        let mut selection = crate::text_selection::Selection::new(frame, row, col, false);
        selection.update(row, col + 7);
        assert_eq!(selection.text(), "$ycoding");

        app.draft.clear();
        app.transcript.messages.push(json!({"id":"skill_msg","type":"user","text":"A long wrapped message before invoking $ycoding and then another phrase $HOME $20","metadata":{"skills":[{"id":"ycoding","name":"YCoding"}]},"time":{"created":1,"consumed":1}}));
        let frame = super::frame(&app, size);
        let (row, col) = frame
            .lines
            .iter()
            .enumerate()
            .find_map(|(row, line)| {
                let cells = terminal::cells(line, size.0);
                cells
                    .windows(8)
                    .position(|cells| {
                        cells.iter().map(|cell| cell.1.as_str()).collect::<String>() == "★ycoding"
                    })
                    .map(|col| (row, col))
            })
            .expect("highlighted sent skill");
        let cells = terminal::cells(&frame.lines[row], size.0);
        assert!(
            cells[col..col + 8]
                .iter()
                .all(|cell| cell.0.foreground_color == Some(chrome::INFO))
        );
        let background = cells[col].0.background_color;
        assert!(
            cells[col..col + 8]
                .iter()
                .all(|cell| cell.0.background_color == background)
        );
        assert_ne!(cells[col + 8].0.background_color, background);
        painted(&frame, row, col);
        let mut selection = crate::text_selection::Selection::new(frame, row, col, false);
        selection.update(row, col + 7);
        assert_eq!(selection.text(), "$ycoding");
    }

    #[test]
    fn wrapped_skill_display_keeps_caret_and_non_skill_dollars() {
        let mut app = crate::browse::sample();
        app.draft.clear();
        app.draft
            .insert("😀 abcdefghijklmnop $extraordinarilylongskill $HOME $20");
        let size = (55, 20);
        let plain = super::frame(&app, size);
        let original = app.draft.text();
        app.skill_catalog = vec![json!({"id":"extraordinarilylongskill","name":"Example"})];
        let styled = super::frame(&app, size);
        assert_eq!(styled.cursor, plain.cursor);
        assert_eq!(app.draft.text(), original);
        let visible = styled
            .lines
            .iter()
            .flat_map(|line| terminal::cells(line, size.0))
            .map(|cell| cell.1)
            .collect::<String>();
        assert!(visible.contains("★extraordinarily"), "{visible:?}");
        assert!(
            visible.contains("$HOME") && visible.contains("$20"),
            "{visible:?}"
        );
    }

    #[test]
    fn wheel_keeps_an_expanded_recall_anchored_during_live_text_and_refresh() {
        let size = (144, 24);
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        app.online = true;
        app.fresh = true;
        app.transcript.running = true;
        let page = |seq, text: &str| {
            json!({"sourceEpoch":"epoch","session":{"id":"ses_test","title":"Fixture"},"watermark":{"aggregateID":"ses_test","seq":seq},"messages":[
                {"id":"msg_user","type":"user","text":"Please check the quoted filename and parser output. ".repeat(8),"time":{"created":1,"consumed":1}},
                {"id":"msg_live","type":"assistant","content":[{"type":"text","text":text}],"time":{"created":3}}
            ]})
        };
        let cooking = (0..18)
            .map(|i| format!("Working on parser case {i}"))
            .collect::<Vec<_>>()
            .join("\n\n");
        app.transcript
            .latest("ses_test", "epoch", page(10, &cooking))
            .unwrap();
        let recall = json!({"id":"evt_recall","type":"session.recall.recorded","created":2,"data":{"key":"parser","trigger":"prompt","methods":["bm25"],"outcome":"injected","items":[{"kind":"memory","id":"guide","stage":"injected","method":"bm25","source":{"id":"fixture","revision":"r1"}}],"elapsedMs":2,"injectedTokens":9}});
        app.recall.event(&recall);
        app.expanded_changes.insert(Hit::Toggle {
            message: "evt_recall".into(),
            part: "recall".into(),
            target: "recall".into(),
        });
        let before = frame(&app, size);
        let (width, rows) = chat_geometry(&app, size);
        let layout = transcript(&app, width);
        let recall_block = layout
            .blocks
            .iter()
            .find(|block| block.id == "evt_recall")
            .unwrap();
        let expected = Anchor {
            id: "evt_recall".into(),
            line: recall_block
                .rows()
                .iter()
                .position(|line| line.text.contains("trigger prompt"))
                .unwrap(),
        };
        let step = transcript_start(&app, &layout, rows) - (recall_block.start + expected.line);
        app.settings
            .update(&["scroll", "speed"], json!(step))
            .unwrap();
        let wheel = |up| terminal::Key::Wheel {
            up,
            row: 5,
            col: 12,
        };
        app.press(wheel(true), size);
        assert_eq!(app.transcript.anchor.as_ref(), Some(&expected));
        let moved = frame(&app, size);
        assert_ne!(
            before.lines[bar_rows(size.1)],
            moved.lines[bar_rows(size.1)]
        );
        assert!(
            moved.lines[bar_rows(size.1)]
                .text
                .contains("trigger prompt")
        );
        let delta = json!({"type":"session.text.delta","sourceEpoch":"epoch","durable":{"aggregateID":"ses_test","seq":11},"data":{"assistantMessageID":"msg_live","delta":"\n\nNew streamed output"}});
        assert_eq!(
            app.transcript.event("ses_test", "epoch", &delta),
            crate::transcript::Event::Applied
        );
        app.recall.event(&json!({"id":"evt_recall_second","type":"session.recall.recorded","created":4,"data":{"key":"second","trigger":"prompt","methods":["bm25"],"outcome":"injected","items":[{"kind":"memory","id":"another","stage":"injected","method":"bm25","source":{"id":"fixture","revision":"r1"}}],"elapsedMs":3,"injectedTokens":4}}));
        app.transcript
            .latest(
                "ses_test",
                "epoch",
                page(12, &format!("{cooking}\n\nNew streamed output")),
            )
            .unwrap();
        assert_eq!(app.transcript.anchor.as_ref(), Some(&expected));
        assert_eq!(
            frame(&app, size).lines[bar_rows(size.1)].text,
            moved.lines[bar_rows(size.1)].text
        );
        app.settings
            .update(&["scroll", "speed"], json!(200))
            .unwrap();
        app.press(wheel(false), size);
        assert!(app.transcript.anchor.is_none());
        assert!(
            frame(&app, size)
                .lines
                .iter()
                .any(|line| line.text.contains("New streamed output"))
        );
    }

    #[test]
    fn a_newer_snapshot_window_leaves_the_reader_on_the_row_they_scrolled_to() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        let size = (144, 24);
        let page = |seq, offset| json!({"sourceEpoch":"epoch","session":{"id":"ses_test","title":"Fixture"},"watermark":{"aggregateID":"ses_test","seq":seq},"before":format!("older_{offset}"),"messages":(offset..offset+100).map(|i| json!({"id":format!("msg_{i}"),"type":"user","text":format!("User message {i}")})).collect::<Vec<_>>()});
        app.transcript
            .latest("ses_test", "epoch", page(100, 0))
            .unwrap();
        let (width, rows) = chat_geometry(&app, size);
        let step = transcript(&app, width).len - rows - 1;
        assert!(scroll(&mut app, size, true, Some(step)));
        assert_eq!(app.transcript.anchor.as_ref().unwrap().id, "msg_0");
        assert!(
            frame(&app, size)
                .lines
                .iter()
                .any(|line| line.text.contains("User message 0"))
        );
        app.transcript
            .latest("ses_test", "epoch", page(120, 20))
            .unwrap();
        assert_eq!(app.transcript.anchor.as_ref().unwrap().id, "msg_0");
        assert!(
            frame(&app, size)
                .lines
                .iter()
                .any(|line| line.text.contains("User message 0"))
        );
        assert!(scroll(&mut app, size, true, Some(3)));
    }

    #[test]
    fn scrolling_to_a_cached_window_boundary_does_not_jump_back_to_tail() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        let size = (144, 24);
        app.transcript.info = json!({"id":"ses_test"});
        app.transcript.before = Some("older".into());
        app.transcript.messages = (0..500).map(|i| json!({"id":format!("msg_{i}"),"type":"user","text":format!("Boundary message {i}")})).collect();
        assert!(!scroll(&mut app, size, true, Some(10_000)));
        assert_eq!(app.transcript.anchor.as_ref().unwrap().id, "msg_100");
        assert!(
            frame(&app, size)
                .lines
                .iter()
                .any(|line| line.text.contains("Boundary message 100"))
        );
        assert!(scroll(&mut app, size, true, Some(10_000)));
        assert!(
            frame(&app, size)
                .lines
                .iter()
                .any(|line| line.text.contains("Boundary message 0"))
        );
    }

    #[test]
    fn composer_hit_uses_visible_draft_rows_and_rail_occlusion() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        app.transcript.info = json!({"id":"ses_test"});
        app.rail.open = true;
        let docked = (144, 28);
        let draft_row = frame(&app, docked).cursor.unwrap().1 as usize;
        let text = crate::atelier::TEXT_COLUMN;
        assert_eq!(
            composer_hit(&app, docked, draft_row, text),
            Some((0, 0, 93, 6))
        );
        assert_eq!(composer_hit(&app, docked, draft_row, 108), None);
        assert_eq!(composer_hit(&app, docked, draft_row - 1, text), None);
        assert_eq!(composer_hit(&app, docked, 27, text), None);
        app.rail.open = true;
        app.draft.insert(&"wide wrapped draft ".repeat(12));
        let overlay = (100, 28);
        let draft_start = SessionGeometry::new(&app, overlay).draft_start();
        assert_eq!(
            composer_hit(&app, overlay, draft_start + 1, text + 2),
            Some((1, 2, 92, 6))
        );
        assert_eq!(composer_hit(&app, overlay, draft_start + 1, 68), None);
        crate::find::open(&mut app);
        assert_eq!(composer_hit(&app, overlay, draft_start, text), None);
    }

    #[test]
    fn captured_transcript_diff_respects_split_threshold_and_wrap() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        app.transcript.info = json!({"id":"ses_test"});
        app.transcript.messages =
            vec![json!({"id":"msg_capture","type":"user","text":"Make the reported edit"})];
        let long = "continuation ".repeat(14);
        app.changes = vec![json!({
            "path": "file.txt", "placementMessageID": "msg_capture",
            "additions": 1, "deletions": 1, "status": "modified",
            "files": [{"path":"file.txt","diff": format!("--- a/file.txt\n+++ b/file.txt\n@@ -3,2 +8,2 @@\n-before-edit {long}lastword\n+after-edit {long}lastword\n context-edit")}],
        })];
        app.expanded_changes.insert(Hit::Change {
            message: "msg_capture".into(),
            path: None,
        });
        app.expanded_changes.insert(Hit::Change {
            message: "msg_capture".into(),
            path: Some("file.txt".into()),
        });
        let rendered = |app: &App, width| {
            let layout = transcript(app, width);
            layout
                .visible(0, layout.len)
                .map(|line| line.text)
                .collect::<Vec<_>>()
        };
        app.apply_settings(crate::settings::Settings::with(
            json!({"diffs":{"view":"split","wrap":"none"}}),
        ));
        let narrow = rendered(&app, 116);
        assert!(
            narrow
                .iter()
                .any(|line| line.contains("before-edit") && !line.contains("after-edit"))
        );
        assert!(
            narrow
                .iter()
                .any(|line| line.contains("after-edit") && !line.contains("before-edit"))
        );
        let wide = rendered(&app, 117);
        assert!(
            wide.iter()
                .any(|line| line.contains("before-edit") && line.contains("after-edit"))
        );
        assert!(wide.iter().any(|line| line.contains("4")
            && line.contains("9")
            && line.matches("context-edit").count() == 2));
        assert!(!wide.iter().any(|line| line.contains("lastword")
            || line.contains("@@")
            || line.contains("+++ b/")));

        app.apply_settings(crate::settings::Settings::with(
            json!({"diffs":{"view":"unified","wrap":"word"}}),
        ));
        let wrapped = rendered(&app, 117);
        assert!(wrapped.iter().any(|line| line.contains("lastword")));
        assert!(
            wrapped
                .iter()
                .all(|line| !line.contains("before-edit") || !line.contains("after-edit"))
        );
        app.changes_status = "Captured changes unavailable · Backend timeout".into();
        assert_eq!(rendered(&app, 117), wrapped);
    }

    #[test]
    fn captured_refresh_error_keeps_session_frame_unchanged() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        let size = (144, 24);
        app.transcript.info = json!({"id":"ses_test"});
        app.transcript.messages = (0..20).map(|i| json!({"id":format!("msg_{i}"),"type":"user","text":format!("Parser test {i}")})).collect();
        let rows = bar_rows(size.1)..bar_rows(size.1) + chat_rows(&app, size);
        let ready = frame(&app, size);
        app.changes_status = "Captured changes unavailable · Backend timeout".into();
        let failed = frame(&app, size);
        assert_eq!(failed.lines[rows.clone()], ready.lines[rows.clone()]);
        assert!(app.transcript.anchor.is_none());
        assert_eq!(failed.lines, ready.lines);
        for size in [(80, 10), (144, 24)] {
            app.changes_status.clear();
            let ready = frame(&app, size);
            app.changes_status = "Captured changes unavailable · Backend timeout".into();
            assert_eq!(frame(&app, size).lines, ready.lines);
        }
        scroll(&mut app, size, true, Some(3));
        let anchor = app.transcript.anchor.clone();
        let failed = frame(&app, size);
        app.changes_status = "Loading captured changes".into();
        assert_eq!(frame(&app, size).lines[rows.clone()], failed.lines[rows]);
        assert_eq!(app.transcript.anchor, anchor);
    }

    #[test]
    #[cfg(unix)]
    fn docked_rail_draws_aligned_through_recall_rows() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        app.rail.open = true;
        let size = (144, 40);
        let cols = crate::rail::columns(crate::rail::Placement::Docked, size.0);
        let main = size.0 - cols;
        app.system_light = false;
        app.transcript.info = json!({"id":"ses_test","title":"Synthetic session"});
        app.transcript.messages = vec![
            json!({"id":"msg_user","type":"user","text":"Inspect the transcript","time":{"created":1,"consumed":1}}),
        ];
        for (id, created, outcome, item) in [
            ("first", 2, "injected", "parser".to_owned()),
            ("restored", 4, "restored", "guide".to_owned()),
            ("long", 8, "injected", "long-notice-".repeat(30)),
        ] {
            app.recall.event(&json!({"id":id,"type":"session.recall.recorded","created":created,"data":{"key":id,"trigger":"prompt","methods":["bm25"],"outcome":outcome,"items":[{"kind":"memory","id":item,"stage":if outcome == "restored" {"restored"} else {"injected"},"method":"bm25","source":{"id":"fixture","revision":"r1"}}],"elapsedMs":2,"injectedTokens":9}}));
        }
        app.todos = (0..8)
            .map(|i| json!({"content":format!("Task {i}"),"status":"pending"}))
            .collect();
        let frame = frame(&app, size);
        for (text, shown) in [
            ("Recalled", true),
            ("long-notice", true),
            ("Restored", false),
        ] {
            assert_eq!(
                frame.lines.iter().any(|line| line.text.contains(text)),
                shown,
                "{text}"
            );
        }
        let header = session_header_rows(&app, size.1);
        let rail = crate::rail::render(
            &app,
            cols,
            crate::rail::width(size.0),
            size.1 - header - bar_rows(size.1),
        );
        let mut output = Vec::new();
        output.extend(crate::ui::ansi(&frame));
        let mut screen = vt100::Parser::new(size.1 as u16, size.0 as u16, 0);
        screen.process(&output);
        for (row, _) in frame
            .lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.text.contains("Recalled"))
        {
            let left = screen.screen().cell(row as u16, (main - 1) as u16).unwrap();
            let previous = screen.screen().cell(row as u16, (main - 2) as u16).unwrap();
            assert_eq!(
                left.bgcolor(),
                previous.bgcolor(),
                "transcript edge row {row}"
            );
        }
        let right = Frame {
            width: cols,
            lines: rail.lines,
            cursor: None,
        };
        output.clear();
        output.extend(crate::ui::ansi(&right));
        let mut expected = vt100::Parser::new(size.1 as u16, cols as u16, 0);
        expected.process(&output);
        for row in 0..right.lines.len() {
            for col in 0..cols {
                let actual = screen
                    .screen()
                    .cell((header + row) as u16, (main + col) as u16)
                    .unwrap();
                let wanted = expected.screen().cell(row as u16, col as u16).unwrap();
                assert_eq!(
                    (actual.contents(), actual.bgcolor(), actual.fgcolor()),
                    (wanted.contents(), wanted.bgcolor(), wanted.fgcolor()),
                    "row {} col {col}",
                    header + row
                );
            }
        }
    }

    #[test]
    fn docked_rail_keeps_its_columns_on_short_transcript_and_capture_warning_rows() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        app.rail.open = true;
        let size = (192, 34);
        let cols = crate::rail::columns(crate::rail::Placement::Docked, size.0);
        let main = size.0 - cols;
        app.system_light = false;
        app.transcript.info = json!({"id":"ses_test","title":"Parser migration"});
        app.transcript.before = Some("older".into());
        app.transcript.messages = vec![
            json!({"id":"msg_current","type":"user","text":"Check the parser","time":{"created":1}}),
        ];
        app.recall.event(&json!({"id":"evt_recall","type":"session.recall.recorded","created":2,"data":{"key":"parser","trigger":"prompt","methods":["bm25"],"outcome":"injected","items":[{"kind":"memory","id":"guide","stage":"injected","method":"bm25","source":{"id":"fixture","revision":"r1"}}],"elapsedMs":2,"injectedTokens":9}}));
        app.todos = (0..10)
            .map(|i| json!({"content":format!("Review sample path {i}"),"status":"pending"}))
            .collect();
        let header = session_header_rows(&app, size.1);
        let right = crate::rail::render(
            &app,
            cols,
            crate::rail::width(size.0),
            size.1 - header - bar_rows(size.1),
        );
        let verify = |frame: Frame| {
            for (offset, expected) in right.lines.iter().enumerate() {
                let line = &frame.lines[header + offset];
                let cells = terminal::cells(line, size.0);
                assert_eq!(cells[main].1, "│", "separator on row {}", header + offset);
                assert_eq!(
                    &cells[main..],
                    terminal::cells(expected, cols),
                    "right pane on row {}",
                    header + offset
                );
            }
        };
        let ready = frame(&app, size);
        assert!(
            ready
                .lines
                .iter()
                .any(|line| line.text.contains("Load older history"))
        );
        assert!(
            ready
                .lines
                .iter()
                .any(|line| line.text.contains("Recalled 1 memory: guide"))
        );
        assert!(
            ready
                .lines
                .iter()
                .any(|line| line.text.contains("TODO LIST"))
        );
        verify(ready);
        app.changes_status = format!(
            "Captured changes unavailable · {}",
            "接続に失敗しました ".repeat(30)
        );
        let failed = frame(&app, size);
        assert!(failed.lines.iter().all(|line| !line.text.contains("Retry")));
        verify(failed);
        app.changes_status = "Loading captured changes".into();
        verify(frame(&app, size));
    }

    #[test]
    fn child_and_btw_transcripts_use_the_reading_track_without_the_root_rail() {
        let size = (192, 34);
        for (id, agent) in [("ses_child", "build"), ("ses_btw", "btw")] {
            let mut app = App::new(
                ycoding_client::Location {
                    directory: "/synthetic".into(),
                    workspace_id: None,
                },
                crate::launch::Selection::Exact(id.into()),
            );
            assert!(!app.rail.open);
            app.transcript.info = json!({"id":id,"parentID":"ses_root","agent":agent,"title":"Parser side conversation"});
            app.transcript.messages = vec![
                json!({"id":"msg_user","type":"user","text":"Check parser behavior"}),
                json!({"id":"msg_reply","type":"assistant","content":[{"type":"text","text":"The child session keeps its own transcript."}]}),
            ];
            assert_eq!(
                chat_geometry(&app, size).0,
                148 - 5,
                "the transcript uses the bounded track"
            );
            let frame = frame(&app, size);
            assert!(
                frame
                    .lines
                    .iter()
                    .any(|line| line.text.contains("Check parser behavior"))
            );
            assert!(frame.lines.iter().any(|line| {
                line.text
                    .contains("The child session keeps its own transcript.")
            }));
            assert!(
                frame
                    .lines
                    .iter()
                    .all(|line| !line.text.contains("TODO LIST"))
            );
        }
    }

    #[test]
    fn review_shared_layout_image_slices_charge_each_allocation_once() {
        use crate::graphics::{Picture, Slice, store::Image};
        let rows = || {
            let image = Image::new(Arc::from(vec![42; 4096]));
            Slice::rows(Picture::Ready(image), "chart", 0, 8, 2, [0; 3])
                .map(|slice| {
                    let mut line = Line::new("", Ink::Normal);
                    line.images.push(slice);
                    line
                })
                .collect::<Vec<_>>()
        };
        let first = rows();
        let second = rows();
        let mut shared = terminal::SharedBytes::default();
        let initial = first[0].heap_bytes(&mut shared);
        assert_eq!(
            initial - first[1].heap_bytes(&mut shared),
            4096 + "chart".len()
        );
        assert_eq!(second[0].heap_bytes(&mut shared), initial);
    }

    #[test]
    fn endurance_layout_unfit_key_cannot_displace_warm_tail() {
        let mut app = crate::browse::sample();
        app.transcript.running = true;
        let payload = "x".repeat(64 * 1024);
        let message = |id: &str| json!({"id":id,"type":"assistant","metadata":{"payload":payload},"content":[{"type":"text","text":id}]});
        app.transcript.messages = vec![message("tail")];
        transcript(&app, 100);
        let tail = Arc::clone(&app.transcript_layout.borrow().messages["tail"].lines);
        let warm = app.transcript_layout.borrow().bytes;
        let limit = 96 * 1024;
        assert!(warm < limit);
        app.transcript_layout.borrow_mut().limit = limit;
        app.transcript.messages.insert(0, message("large"));
        for _ in 0..2 {
            let before = app.transcript_layout.borrow().constructed;
            let layout = transcript(&app, 100);
            assert!(
                layout
                    .visible(0, layout.len)
                    .any(|line| line.text.contains("large"))
            );
            let cache = app.transcript_layout.borrow();
            assert_eq!(
                cache.constructed - before,
                1,
                "an uncached visible message must reuse its measured rows in the same paint"
            );
            assert!(
                Arc::ptr_eq(&tail, &cache.messages["tail"].lines),
                "the incoming key cannot fit even without any resident lines"
            );
            assert_eq!(cache.bytes, warm);
        }
        app.transcript
            .messages
            .splice(0..0, (0..40).map(|n| message(&format!("older-{n}"))));
        let layout = transcript(&app, 100);
        let held = layout
            .blocks
            .iter()
            .filter_map(|block| block.lines.get())
            .map(|lines| line_storage(lines, &mut Default::default()))
            .sum::<usize>();
        assert!(held + warm <= limit);
        assert!(
            layout
                .visible(0, 4)
                .any(|line| line.text.contains("older-0"))
        );
        assert!(Arc::ptr_eq(&tail, layout.blocks.last().unwrap().rows()));
    }

    #[test]
    fn endurance_layout_unfit_restore_preserves_visible_rows() {
        let mut app = crate::browse::sample();
        app.transcript.running = true;
        app.transcript.messages = vec![
            json!({"id":"old","type":"assistant","content":[{"type":"text","text":"Old formatted paragraph.\n\n".repeat(48)}]}),
            json!({"id":"tail","type":"assistant","metadata":{"payload":"x".repeat(128*1024)},"content":[{"type":"text","text":"tail"}]}),
        ];
        transcript(&app, 100);
        let mut cache = app.transcript_layout.borrow_mut();
        let tail = Arc::clone(&cache.messages["tail"].lines);
        let limit = cache.messages["tail"].bytes + 16 * 1024;
        assert!(cache.messages["old"].line_bytes > 16 * 1024);
        assert!(cache.messages["old"].bytes - cache.messages["old"].markdown_bytes < limit);
        *cache = TranscriptCache {
            context: cache.context.take(),
            limit,
            ..Default::default()
        };
        drop(cache);
        transcript(&app, 100);
        let cache = app.transcript_layout.borrow();
        assert!(cache.messages["old"].lines.is_empty());
        assert_eq!(cache.messages["tail"].lines, tail);
        let warm = Arc::clone(&cache.messages["tail"].lines);
        drop(cache);
        let layout = transcript(&app, 100);
        assert!(
            layout
                .visible(0, 4)
                .any(|line| line.text.contains("Old formatted paragraph"))
        );
        let cache = app.transcript_layout.borrow();
        assert!(
            Arc::ptr_eq(&warm, &cache.messages["tail"].lines),
            "a restore that cannot fit beside the keys must not evict the tail"
        );
    }

    #[test]
    fn endurance_layout_cold_blocks_release_evicted_lines_before_first_paint() {
        let mut app = crate::browse::sample();
        app.transcript.running = true;
        app.transcript.messages.clear();
        transcript(&app, 100);
        app.transcript_layout.borrow_mut().limit = 384 * 1024;
        app.transcript.messages = (0..24).map(|i| json!({"id":format!("m{i}"),"type":"assistant","content":[{"type":"text","text":format!("History {i}\n\n{}", "Synthetic paragraph with **styled** text.\n\n".repeat(40))}]})).collect();
        let layout = transcript(&app, 100);
        let cache = app.transcript_layout.borrow();
        assert!(
            cache
                .messages
                .values()
                .any(|entry| entry.height > 0 && entry.lines.is_empty())
        );
        let held = layout
            .blocks
            .iter()
            .filter_map(|block| block.lines.get())
            .map(|lines| line_storage(lines, &mut Default::default()))
            .sum::<usize>();
        assert!(
            held <= cache.limit,
            "cold layout pins {held} bytes after evicting older rows"
        );
        drop(cache);
        assert!(
            layout
                .visible(0, 10)
                .any(|line| line.text.contains("History 0"))
        );
        assert!(
            layout
                .visible(layout.blocks.last().unwrap().start, 10)
                .any(|line| line.text.contains("History 23"))
        );
        assert_eq!(layout.anchor_at(layout.blocks[7].start).unwrap().id, "m7");
    }

    #[test]
    fn endurance_layout_reuses_completed_history_beyond_the_byte_limit() {
        let mut app = crate::browse::sample();
        app.transcript.running = true;
        app.transcript.clock = Some(10_000);
        app.presentation_time = Some(10_000);
        let size = (150, 50);
        let body = (0..600)
            .map(|n| {
                format!("Line {n:06} synthetic **native** response with \x60sample\x60 text.\n\n")
            })
            .collect::<String>();
        app.transcript.messages = (0..20).flat_map(|n| [
            json!({"id":format!("u{n}"),"type":"user","text":"next", "time":{"created":1,"consumed":1}}),
            json!({"id":format!("a{n}"),"type":"assistant","content":[{"type":"text","text":format!("Cycle {n}\n\n{body}")}], "time":{"created":2,"completed":3},"finish":"stop"})
        ]).collect();
        app.transcript.messages.extend([
            json!({"id":"prompt","type":"user","text":"continue","time":{"created":4,"consumed":4}}),
            json!({"id":"live","type":"assistant","content":[{"type":"text"}],"time":{"created":5}}),
        ]);
        let id = app.id.clone().unwrap();
        let append = |app: &mut App, text: &str| {
            let event = json!({"type":"session.text.delta","sourceEpoch":"epoch","data":{"sessionID":id,"assistantMessageID":"live","ordinal":0,"delta":text}});
            app.transcript.event(&id, "epoch", &event);
        };
        append(&mut app, "Active tail");
        let initial = frame(&app, size);
        let built = app.transcript_layout.borrow().constructed;
        assert!(
            initial
                .lines
                .iter()
                .any(|line| line.text.contains("Active tail"))
        );
        assert_eq!(initial, frame(&app, size));
        assert_eq!(
            app.transcript_layout.borrow().constructed,
            built,
            "an unchanged tail must not reconstruct over-budget history"
        );
        for n in 1..=3 {
            append(&mut app, &format!("\n\nUpdate {n}"));
            scroll(&mut app, size, true, Some(3));
            scroll(&mut app, size, false, Some(3));
            assert!(
                frame(&app, size)
                    .lines
                    .iter()
                    .any(|line| line.text.contains(&format!("Update {n}")))
            );
            let cache = app.transcript_layout.borrow();
            assert_eq!(cache.constructed, built + n);
            assert!(cache.bytes <= cache.limit);
        }
        let (starts, start) = message_starts(&app, size);
        let first = starts.iter().find(|(id, _)| id == "a0").unwrap().1;
        scroll(&mut app, size, true, Some(start - first));
        let old = frame(&app, size);
        let row = old
            .lines
            .iter()
            .position(|line| line.text.contains("Line 000000"))
            .unwrap();
        let point = transcript_point(&app, size, (row, 8), false).unwrap();
        assert_eq!(point.id, "a0");
        let (anchor, head) = transcript_paragraph(&app, size, &point).unwrap();
        let copy = transcript_text(&app, size, &Anchors { anchor, head, size }).unwrap();
        assert!(
            copy.contains("Line 000000 synthetic native response with sample text."),
            "{copy}"
        );
        let built = app.transcript_layout.borrow().constructed;
        assert_eq!(frame(&app, size), old);
        assert_eq!(app.transcript_layout.borrow().constructed, built);
        scroll(&mut app, size, false, Some(start - first));
        assert!(app.transcript.anchor.is_none());
        assert!(
            frame(&app, size)
                .lines
                .iter()
                .any(|line| line.text.contains("Update 3"))
        );
        let cache = app.transcript_layout.borrow();
        assert!(cache.bytes <= cache.limit);
        assert_eq!(
            cache.bytes,
            cache
                .messages
                .values()
                .map(|entry| entry.bytes)
                .sum::<usize>()
        );
    }

    fn shared_table_app() -> App {
        let mut app = crate::browse::sample();
        app.transcript.running = true;
        app.transcript.messages.clear();
        transcript(&app, 36);
        let table = format!(
            "| Key | Value |\n| --- | --- |\n{}",
            "| widget | synthetic record |\n".repeat(256)
        );
        app.transcript.messages.push(
            json!({"id":"table", "type":"assistant", "content":[{"type":"text", "text":table}]}),
        );
        app
    }

    #[test]
    fn review_shared_layout_table_fits_fixed_budget_and_reuses_rows() {
        let app = shared_table_app();
        let budget = 1536 * 1024;
        app.transcript_layout.borrow_mut().limit = budget;
        let lines = Arc::clone(transcript(&app, 36).blocks[0].rows());
        let sources = lines
            .iter()
            .filter_map(|line| match &line.copy {
                terminal::CopyMeta::TableRow { markdown, .. } => Some(markdown),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(sources.len() * sources[0].len() > budget);
        assert!(sources.iter().all(|source| Arc::ptr_eq(source, sources[0])));
        let cache = app.transcript_layout.borrow();
        assert!(
            cache.messages.contains_key("table"),
            "one shared table must fit the layout budget"
        );
        assert!(cache.bytes <= budget);
        drop(cache);
        assert!(Arc::ptr_eq(&lines, transcript(&app, 36).blocks[0].rows()));
        assert_eq!(app.transcript_layout.borrow().constructed, 1);
    }

    #[test]
    fn review_shared_layout_table_reuses_rows_after_markdown_eviction() {
        let mut app = shared_table_app();
        let lines = Arc::clone(transcript(&app, 36).blocks[0].rows());
        let source = lines
            .iter()
            .find_map(|line| match &line.copy {
                terminal::CopyMeta::TableRow { markdown, .. } => Some(markdown),
                _ => None,
            })
            .unwrap();
        let cache = app.transcript_layout.borrow();
        let entry = &cache.messages["table"];
        assert!(entry.markdown_bytes > 0);
        assert_eq!(
            entry
                .markdown
                .heap_bytes(&mut terminal::SharedBytes::default()),
            entry.markdown_bytes + source.len()
        );
        let line_bytes = entry.bytes - entry.markdown_bytes;
        let used = cache.bytes;
        drop(cache);
        app.transcript_layout.borrow_mut().limit = used;
        app.transcript.messages.push(
            json!({"id":"tail", "type":"assistant", "content":[{"type":"text", "text":"next"}]}),
        );
        for _ in 0..2 {
            let layout = transcript(&app, 36);
            let cache = app.transcript_layout.borrow();
            assert!(Arc::ptr_eq(&lines, layout.blocks[0].rows()));
            assert_eq!(cache.messages["table"].markdown_bytes, 0);
            assert_eq!(cache.bytes, line_bytes + cache.messages["tail"].bytes);
            assert_eq!(cache.constructed, 2);
        }
    }

    #[test]
    fn review_layout_bytes_bounds_cached_payloads_and_markdown_without_redrawing_the_tail() {
        let mut app = crate::browse::sample();
        app.transcript.clock = Some(10_000);
        for n in 0..30 {
            app.transcript.messages = vec![json!({"id":format!("old-{n}"), "type":"assistant",
                "content":[{"type":"text","text":"settled"}], "metadata":{"payload":"x".repeat(512*1024)}})];
            transcript(&app, 100);
        }
        app.transcript.messages = vec![json!({"id":"tail", "type":"assistant",
            "content":[{"type":"text","text":"visible words ".repeat(4096)}]})];
        let first = transcript(&app, 100);
        let cache = app.transcript_layout.borrow();
        let retained = cache
            .messages
            .values()
            .map(|entry| {
                entry.message["metadata"]["payload"]
                    .as_str()
                    .map_or(0, str::len)
                    + entry.markdown.glyph_storage()
            })
            .sum::<usize>();
        assert!(
            retained <= 16 * 1024 * 1024,
            "payloads and Markdown glyphs alone retained {retained} bytes"
        );
        assert!(cache.messages.contains_key("tail"));
        assert!(cache.messages["tail"].markdown.glyph_storage() > 0);
        assert!(cache.bytes <= cache.limit);
        assert_eq!(
            cache.bytes,
            cache
                .messages
                .values()
                .map(|entry| entry.bytes)
                .sum::<usize>()
        );
        let built = cache.constructed;
        drop(cache);
        let again = transcript(&app, 100);
        assert_eq!(app.transcript_layout.borrow().constructed, built);
        assert!(Arc::ptr_eq(
            first.blocks.last().unwrap().rows(),
            again.blocks.last().unwrap().rows()
        ));
        assert_eq!(
            first.visible(0, first.len).collect::<Vec<_>>(),
            again.visible(0, again.len).collect::<Vec<_>>()
        );
    }

    #[test]
    fn review_layout_bytes_overflow_does_not_evict_a_warm_tail_or_hide_uncached_rows() {
        let mut app = crate::browse::sample();
        app.transcript.clock = Some(10_000);
        app.transcript.messages = vec![
            json!({"id":"tail", "type":"assistant", "content":[{"type":"text", "text":"stable"}]}),
        ];
        let tail = Arc::clone(transcript(&app, 100).blocks.last().unwrap().rows());
        let budget = app.transcript_layout.borrow().bytes;
        app.transcript_layout.borrow_mut().limit = budget;
        app.transcript.messages.insert(0, json!({"id":"uncached", "type":"assistant", "metadata":{"payload":"x".repeat(budget)}, "content":[{"type":"text", "text":"oversized"}]}));
        for _ in 0..2 {
            let layout = transcript(&app, 100);
            assert!(
                layout
                    .visible(0, layout.len)
                    .any(|line| line.text.contains("oversized"))
            );
            assert!(Arc::ptr_eq(&tail, layout.blocks.last().unwrap().rows()));
            let cache = app.transcript_layout.borrow();
            assert_eq!(cache.bytes, budget);
            assert!(!cache.messages.contains_key("uncached"));
        }
    }

    #[test]
    fn stream_performance_reuses_reasoning_within_one_motion_sample() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        app.transcript.running = true;
        app.presentation_time = Some(10_000);
        app.transcript.clock = Some(10_000);
        app.transcript.messages = vec![
            json!({"id":"reason","type":"assistant","content":[{"type":"reasoning","text":"thinking"}]}),
        ];
        let size = (110, 40);
        let first = frame(&app, size);
        assert_eq!(app.transcript_layout.borrow().constructed, 1);
        app.transcript.clock = Some(10_035);
        assert_eq!(first, frame(&app, size));
        assert_eq!(app.transcript_layout.borrow().constructed, 1);
        app.transcript.clock = Some(10_000 + crate::ink::STEP_MS);
        let next = frame(&app, size);
        assert_ne!(first, next);
        assert_eq!(app.transcript_layout.borrow().constructed, 2);
        *app.transcript_layout.borrow_mut() = TranscriptCache::default();
        assert_eq!(next, frame(&app, size));
    }

    #[test]
    fn background_rows_follow_each_exit_and_stop_counting_elapsed_time() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        app.transcript.running = true;
        app.transcript.still = true;
        app.transcript.clock = Some(5_000);
        for id in ["late-a", "late-b"] {
            app.shells.push(crate::shell::Shell {
                id: id.into(),
                owner: "ses_test".into(),
                session: "Command pair".into(),
                label: "Main chat".into(),
                location: None,
                info: json!({"status":"running", "time":{"started":1000}}),
            });
            app.transcript.messages.push(json!({"id":format!("msg_{id}"),"type":"assistant","content":[{
                "type":"tool","name":"shell","id":format!("part_{id}"),"time":{"created":1000,"completed":1010},
                "state":{"status":"completed","input":{"command":id,"background":true},"structured":{"shellID":id}}
            }]}));
        }
        let row = |app: &App, command: &str| {
            frame(app, (120, 36))
                .lines
                .into_iter()
                .find(|line| line.text.contains(command))
                .expect("command visible")
                .text
        };
        assert!(row(&app, "late-a").contains("running · background"));
        app.shells[0].info =
            json!({"status":"exited", "exit":0, "time":{"started":1000,"completed":4000}});
        let a = row(&app, "late-a");
        assert!(
            a.contains("exited 0 · background · 3s") && !a.contains("running"),
            "{a}"
        );
        assert!(row(&app, "late-b").contains("running · background"));
        app.shells[1].info = json!({"status":"exited", "time":{"started":1000,"completed":5000}});
        assert!(row(&app, "late-b").contains("exited · background · 4s"));
        app.shells[1].info["exit"] = json!(7);
        let b = row(&app, "late-b");
        assert!(
            b.contains("exited 7 · background · 4s") && b.contains("!!"),
            "{b}"
        );
        app.transcript.clock = Some(15_100);
        assert_eq!(row(&app, "late-a"), a);
        assert_eq!(row(&app, "late-b"), b);
        app.shells[0].info["status"] = json!("killed");
        app.shells[0].info["exit"] = Value::Null;
        assert!(row(&app, "late-a").contains("killed · background"));
    }

    #[test]
    fn finished_shell_rows_reuse_layout_while_active_shell_rows_advance() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        app.presentation_time = Some(2_100);
        app.transcript.clock = Some(2_100);
        app.transcript.running = true;
        app.transcript.messages = vec![
            json!({"id":"done","type":"assistant","content":[{"type":"tool","id":"t0","name":"bash","state":{"status":"completed","input":{"command":"cargo test parser"}},"time":{"created":1000,"completed":2000}}]}),
            json!({"id":"active","type":"assistant","content":[{"type":"tool","id":"t1","name":"bash","state":{"status":"running","input":{"command":"cargo check parser"}},"time":{"created":1000}}]}),
        ];
        let size = (100, 30);
        let before = frame(&app, size);
        assert_eq!(app.transcript_layout.borrow().constructed, 2);
        app.transcript.clock = Some(5_100);
        let after = frame(&app, size);
        assert_eq!(app.transcript_layout.borrow().constructed, 3);
        assert_ne!(before, after);
        *app.transcript_layout.borrow_mut() = TranscriptCache::default();
        assert_eq!(after, frame(&app, size));
    }

    #[test]
    fn advancing_clock_reuses_settled_tools_and_updates_live_elapsed() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        app.transcript.running = true;
        app.transcript.still = true;
        app.transcript.clock = Some(10_000);
        app.transcript.messages = (0..25).map(|i| json!({"id":format!("m{i}"),"type":"assistant","content":[{"type":"tool","id":format!("t{i}"),"name":"read","time":{"created":1000,"completed":2000},"state":{"status":"completed","input":{"path":"file.txt"}}}]})).collect();
        app.transcript.messages.push(json!({"id":"live","type":"assistant","content":[{"type":"tool","id":"live-tool","name":"read","time":{"created":1000},"state":{"status":"running","input":{"path":"file.txt"}}}]}));
        let first = frame(&app, (110, 40));
        assert!(first.lines.iter().any(|line| line.text.contains("9s")));
        assert_eq!(app.transcript_layout.borrow().constructed, 26);
        frame(&app, (110, 40));
        assert_eq!(app.transcript_layout.borrow().constructed, 26);
        app.transcript.clock = Some(12_000);
        let next = frame(&app, (110, 40));
        assert!(next.lines.iter().any(|line| line.text.contains("11s")));
        assert_eq!(app.transcript_layout.borrow().constructed, 27);
        *app.transcript_layout.borrow_mut() = TranscriptCache::default();
        assert_eq!(next, frame(&app, (110, 40)));
    }

    #[test]
    fn advancing_clock_updates_animated_reasoning_and_incomplete_settled_tool() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        app.transcript.running = true;
        app.presentation_time = Some(10_000);
        app.transcript.clock = Some(10_000);
        app.transcript.messages = vec![
            json!({"id":"reason","type":"assistant","content":[{"type":"reasoning","text":"thinking"}]}),
            json!({"id":"tool","type":"assistant","content":[{"type":"tool","id":"t","name":"write","state":{"status":"completed","input":{}}}]}),
        ];
        let before = frame(&app, (110, 40));
        app.transcript.clock = Some(10_000 + crate::ink::STEP_MS);
        let after = frame(&app, (110, 40));
        assert_ne!(before, after);
        assert_eq!(app.transcript_layout.borrow().constructed, 4);
        *app.transcript_layout.borrow_mut() = TranscriptCache::default();
        assert_eq!(after, frame(&app, (110, 40)));
    }

    #[test]
    fn cached_rows_follow_provider_catalog_changes() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        app.transcript.clock = Some(10_000);
        app.transcript.still = true;
        let model = json!({"providerID": "acme", "id": "one"});
        app.models = vec![json!({"providerID": "acme", "id": "one", "name": "One"})];
        app.transcript.messages = vec![json!({
            "id": "reply", "type": "assistant", "agent": "build", "model": model,
            "content": [{"type": "text", "text": "done"}], "finish": "stop",
            "time": {"created": 1, "completed": 2}
        })];
        let text = |app: &App| {
            frame(app, (110, 40))
                .lines
                .iter()
                .map(|line| line.text.clone())
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(text(&app).contains("acme/One"));
        app.providers = vec![json!({"id": "acme", "name": "Acme Cloud"})];
        let warm = text(&app);
        assert!(warm.contains("Acme Cloud/One"), "{warm}");
        *app.transcript_layout.borrow_mut() = TranscriptCache::default();
        assert_eq!(warm, text(&app));
    }

    #[test]
    fn transcript_layout_reuses_unchanged_rows_and_invalidates_changed_state() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        app.transcript.clock = Some(10_000);
        app.transcript.still = true;
        app.transcript.messages = (0..40).map(|i| json!({"id":format!("msg_{i}"),"type":"assistant","content":[{"type":"text","text":format!("message {i}")}],"time":{"created":1,"completed":2}})).collect();
        let first = frame(&app, (110, 40));
        assert_eq!(app.transcript_layout.borrow().constructed, 40);
        app.draft.insert("x");
        let warm = frame(&app, (110, 40));
        assert_eq!(app.transcript_layout.borrow().constructed, 40);
        *app.transcript_layout.borrow_mut() = TranscriptCache::default();
        assert_eq!(warm, frame(&app, (110, 40)));
        app.transcript.messages[39]["content"][0]["text"] = json!("updated");
        let changed = frame(&app, (110, 40));
        assert_eq!(app.transcript_layout.borrow().constructed, 41);
        *app.transcript_layout.borrow_mut() = TranscriptCache::default();
        assert_eq!(changed, frame(&app, (110, 40)));
        let resized = frame(&app, (80, 25));
        assert_eq!(app.transcript_layout.borrow().constructed, 80);
        *app.transcript_layout.borrow_mut() = TranscriptCache::default();
        assert_eq!(resized, frame(&app, (80, 25)));
        assert_ne!(first, changed);
    }

    #[test]
    fn streaming_parts_reuse_markdown_across_message_rebuilds() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        app.presentation_time = Some(10_000);
        app.transcript.clock = Some(10_000);
        app.transcript.running = true;
        app.transcript.messages = vec![json!({
            "id": "stream", "type": "assistant",
            "content": [
                {"type":"text", "text":"**stable first**"},
                {"type":"tool", "name":"read", "state":{"status":"running", "input":{"path":"a"}}},
                {"type":"text", "text":"live second"}
            ]
        })];
        let initial = frame(&app, (110, 40));
        assert_eq!(
            app.transcript_layout.borrow().messages["stream"]
                .markdown
                .rebuilds(),
            2
        );

        app.transcript.clock = Some(10_100);
        let clock = frame(&app, (110, 40));
        assert_eq!(app.transcript_layout.borrow().constructed, 2);
        assert_eq!(
            app.transcript_layout.borrow().messages["stream"]
                .markdown
                .rebuilds(),
            2
        );
        *app.transcript_layout.borrow_mut() = TranscriptCache::default();
        assert_eq!(clock, frame(&app, (110, 40)));

        app.transcript.messages[0]["content"][2]["text"] = json!("live second updated");
        let delta = frame(&app, (110, 40));
        assert_eq!(
            app.transcript_layout.borrow().messages["stream"]
                .markdown
                .rebuilds(),
            3
        );
        *app.transcript_layout.borrow_mut() = TranscriptCache::default();
        assert_eq!(delta, frame(&app, (110, 40)));
        assert_ne!(initial, delta);

        let resized = frame(&app, (80, 25));
        assert_eq!(
            app.transcript_layout.borrow().messages["stream"]
                .markdown
                .rebuilds(),
            2
        );
        *app.transcript_layout.borrow_mut() = TranscriptCache::default();
        assert_eq!(resized, frame(&app, (80, 25)));
    }

    #[test]
    fn find_navigation_reuses_unaffected_transcript_and_keeps_highlights_visible() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        app.fresh = true;
        app.transcript.running = true;
        app.presentation_time = Some(10_000);
        app.transcript.messages = (0..6)
            .map(|index| {
                json!({
                    "id": format!("m{index}"), "type": "assistant",
                    "content": [{"type":"text", "text": format!("needle {index}")}]
                })
            })
            .collect();
        crate::find::open(&mut app);
        crate::find::key(&mut app, &terminal::Key::Paste("needle".into()));
        let initial = frame(&app, (110, 40));
        let built = app.transcript_layout.borrow().constructed;
        assert_eq!(built, 6);
        assert_eq!(app.transcript.anchor.as_ref().unwrap().id, "m0");
        crate::find::key(&mut app, &terminal::Key::Down);
        let next = frame(&app, (110, 40));
        assert_eq!(app.transcript.anchor.as_ref().unwrap().id, "m1");
        assert_eq!(app.transcript_layout.borrow().constructed, built + 2);
        assert_eq!(
            app.transcript_layout.borrow().messages["m0"]
                .markdown
                .rebuilds(),
            1
        );
        assert_eq!(
            app.transcript_layout.borrow().messages["m1"]
                .markdown
                .rebuilds(),
            1
        );
        assert_ne!(initial, next);
        *app.transcript_layout.borrow_mut() = TranscriptCache::default();
        assert_eq!(next, frame(&app, (110, 40)));
        crate::find::key(&mut app, &terminal::Key::Up);
        assert_eq!(app.transcript.anchor.as_ref().unwrap().id, "m0");
        let previous = frame(&app, (110, 40));
        *app.transcript_layout.borrow_mut() = TranscriptCache::default();
        assert_eq!(previous, frame(&app, (110, 40)));
    }

    #[test]
    fn cached_transcript_replaces_the_previous_completed_todo() {
        for parent in [Value::Null, json!("ses_parent")] {
            let mut app = App::new(
                ycoding_client::Location {
                    directory: "/synthetic".into(),
                    workspace_id: None,
                },
                crate::launch::Selection::Exact("ses_test".into()),
            );
            app.fresh = true;
            app.transcript.running = true;
            app.transcript.clock = Some(1000);
            // A running Session animates its spine; hold the clock so both frames share a phase.
            app.presentation_time = Some(1000);
            app.transcript.info = json!({"parentID": parent});
            app.transcript.messages = vec![
                json!({"id":"old", "type":"assistant", "content":[{"id":"old-todo", "type":"tool", "name":"todowrite", "state":{"status":"completed", "input":{"todos":[{"content":"Old task", "status":"pending"}]}, "structured":{"todos":[{"content":"Old task", "status":"pending"}]}}}]}),
                json!({"id":"unrelated", "type":"assistant", "content":[{"type":"text", "text":"Unrelated message"}]}),
            ];
            let text = |app: &App| {
                frame(app, (110, 40))
                    .lines
                    .iter()
                    .map(|line| line.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            assert!(text(&app).contains("Old task"));
            let before = app.transcript_layout.borrow().constructed;
            app.transcript.messages.push(json!({"id":"new", "type":"assistant", "content":[{"id":"new-todo", "type":"tool", "name":"todowrite", "state":{"status":"completed", "input":{"todos":[{"content":"New task", "status":"pending"}]}, "structured":{"todos":[{"content":"New task", "status":"pending"}]}}}]}));
            let warm = text(&app);
            assert!(!warm.contains("Old task"));
            assert!(warm.contains("New task"));
            assert_eq!(app.transcript_layout.borrow().constructed - before, 2);
            *app.transcript_layout.borrow_mut() = TranscriptCache::default();
            assert_eq!(warm, text(&app));
        }
    }

    #[test]
    fn cached_transcript_matches_fresh_frames_across_rendering_changes() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        app.fresh = true;
        app.transcript.running = true;
        app.transcript.clock = Some(10_000);
        app.presentation_time = Some(10_000);
        app.transcript.messages = vec![
            json!({"id":"m1","type":"assistant","content":[{"type":"reasoning","text":"thinking"},{"type":"text","text":"Some result"},{"type":"tool","id":"t1","name":"read","state":{"status":"running","time":{"created":1000}}}]}),
            json!({"id":"m2","type":"user","text":"hello","time":{}}),
        ];
        let check = |app: &App| {
            let warm = frame(app, (110, 40));
            *app.transcript_layout.borrow_mut() = TranscriptCache::default();
            assert_eq!(warm, frame(app, (110, 40)));
        };
        check(&app);
        app.transcript.clock = Some(11_000);
        check(&app);
        app.settings
            .update(&["session", "thinking"], json!("hide"))
            .unwrap();
        check(&app);
        app.settings
            .update(&["theme", "name"], json!("dracula"))
            .unwrap();
        check(&app);
        app.expanded_changes.insert(Hit::Toggle {
            message: "m1".into(),
            part: "t1".into(),
            target: "output".into(),
        });
        check(&app);
        app.changes.push(json!({"placementMessageID":"m1","path":"test.txt","status":"modified","files":[{"diff":"+hello"}]}));
        check(&app);
        app.expanded_changes.insert(Hit::Change {
            message: "m1".into(),
            path: None,
        });
        check(&app);
        app.expanded_changes.insert(Hit::Change {
            message: "m1".into(),
            path: Some("test.txt".into()),
        });
        check(&app);
        app.expanded_changes.clear();
        check(&app);
        app.settings.update(&["animations"], json!(false)).unwrap();
        check(&app);
        crate::find::open(&mut app);
        crate::find::key(&mut app, &terminal::Key::Char('r'));
        check(&app);
        let mut selection =
            crate::text_selection::Selection::new(frame(&app, (110, 40)), 5, 2, false);
        selection.update(5, 12);
        app.text_selection = Some(selection);
        check(&app);
        app.transcript
            .pending
            .push(json!({"id":"m3","type":"user","data":{"text":"queued"},"delivery":"queue"}));
        check(&app);
        app.transcript.anchor = Some(Anchor {
            id: "m1".into(),
            line: 0,
        });
        check(&app);
        app.transcript.running = false;
        check(&app);
    }

    #[test]
    fn scrolling_between_tail_and_loaded_window_reuses_rows() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        app.transcript.clock = Some(1000);
        app.transcript.messages=(0..400).map(|i|json!({"id":format!("m{i}"),"type":"assistant","content":[{"type":"text","text":format!("message {i}")}]})).collect();
        frame(&app, (110, 40));
        assert_eq!(app.transcript_layout.borrow().constructed, 400);
        scroll(&mut app, (110, 40), true, Some(3));
        frame(&app, (110, 40));
        scroll(&mut app, (110, 40), false, Some(3));
        frame(&app, (110, 40));
        assert_eq!(app.transcript_layout.borrow().constructed, 400);
    }

    fn bun_home_catalog() -> Vec<crate::slash::Entry> {
        let aliases = fixture("palette-catalog-home.tsv")
            .lines()
            .filter_map(|line| {
                let mut names = line
                    .split('\t')
                    .nth(4)?
                    .split(' ')
                    .filter_map(|name| name.strip_prefix('/'));
                let first = names.next()?.to_owned();
                Some((first, names.map(str::to_owned).collect::<Vec<_>>()))
            })
            .collect::<std::collections::BTreeMap<_, _>>();
        fixture("home-slash-catalog.tsv")
            .lines()
            .map(|line| {
                let (name, description) = line.split_once('\t').unwrap();
                let name = name.trim_start_matches('/').to_owned();
                crate::slash::Entry {
                    aliases: aliases.get(&name).cloned().unwrap_or_default(),
                    name,
                    description: description.into(),
                    command: None,
                }
            })
            .collect()
    }

    #[test]
    fn home_slash_popup_cells_match_the_bun_oracle() {
        let entries = bun_home_catalog();
        assert_eq!(entries.len(), 34);
        let cases = [
            ("home-slash-all-110x50", (110, 50), "/", 0),
            ("home-slash-all-80x24", (80, 24), "/", 0),
            ("home-slash-all-140x40", (140, 40), "/", 0),
            ("home-slash-mo-110x50", (110, 50), "/mo", 0),
            ("home-slash-none-110x50", (110, 50), "/zzqx", 0),
            ("home-slash-down12-110x50", (110, 50), "/", 12),
        ];
        let mut failures = Vec::new();
        for (name, (width, height), text, selected) in cases {
            let mut app = App::new(
                ycoding_client::Location {
                    directory: "/tmp/ycoding/palette-keyboard".into(),
                    workspace_id: None,
                },
                crate::launch::Selection::Home,
            );
            app.draft.insert(text);
            app.slash = Some(selected);
            let frame = crate::home::frame(&app, (width, height), &entries).0;
            failures.extend(compare(
                name,
                &fixture(&format!("{name}.panel")),
                &encode(&frame, (0, 0, width, height)),
            ));
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn an_ended_shell_names_the_key_that_returns_to_the_latest_line() {
        let shell = crate::shell::Shell {
            owner: "ses_lead".into(),
            session: "Release plan".into(),
            label: "Main chat".into(),
            id: "sh_ended".into(),
            location: Some(ycoding_client::Location {
                directory: "/repo".into(),
                workspace_id: None,
            }),
            info: json!({"command":"seq 3","status":"killed","pid":7,"time":{"started":0,"completed":1000}}),
        };
        let frame = shell_frame(
            &shell,
            "",
            "1\n2\n3",
            "",
            0,
            &Default::default(),
            (140, 42),
            2000,
        );
        assert!(
            frame
                .lines
                .iter()
                .any(|line| line.text.contains("End latest · Esc back"))
        );
    }

    #[test]
    fn a_shell_page_names_its_session_and_directory() {
        let shell = crate::shell::Shell {
            id: "sh_one".into(),
            owner: "ses_owner".into(),
            session: "Release plan".into(),
            label: "Main chat".into(),
            location: None,
            info: json!({"command":"cargo test","status":"running","cwd":"/srv/app"}),
        };
        let text = shell_frame(&shell, "", "", "", 0, &Default::default(), (189, 69), 1000)
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        for expected in ["Directory", "Release plan", "/srv/app"] {
            assert!(text.contains(expected), "{expected}:\n{text}");
        }
        assert!(!text.contains("ses_owner"), "{text}");
    }

    #[test]
    fn an_ended_shell_page_shows_how_the_command_ended() {
        for (status, exit, shown, color) in [
            ("running", None, "running 12s", crate::chrome::SUCCESS),
            ("exited", Some(0), "exited 0 · 12s", crate::chrome::SUCCESS),
            ("exited", Some(2), "exited 2 · 12s", crate::chrome::ERROR),
            ("killed", None, "killed 12s", crate::chrome::ERROR),
            (
                "killed",
                Some(137),
                "killed 137 · 12s",
                crate::chrome::ERROR,
            ),
            ("timeout", None, "timeout 12s", crate::chrome::WARNING),
        ] {
            let shell = crate::shell::Shell {
                id: "sh_one".into(),
                owner: "ses_owner".into(),
                session: "Release plan".into(),
                label: "Main chat".into(),
                location: None,
                info: json!({"command":"cargo test","status":status,"exit":exit,"cwd":"/srv/app","time":{"started":1000,"completed":13000}}),
            };
            let frame = shell_frame(&shell, "", "", "", 0, &Default::default(), (189, 69), 13000);
            let title = &frame.lines[1];
            assert!(title.text.trim_end().ends_with(shown), "{}", title.text);
            let cells = crate::terminal::cells(title, 189);
            let end = crate::terminal::cell_width(title.text.trim_end());
            assert_eq!(
                cells[end - 1].0.foreground_color,
                Some(color),
                "{status} {exit:?}"
            );
            let state = shown.split(" · ").next().unwrap().trim_end_matches(" 12s");
            assert!(
                frame
                    .lines
                    .iter()
                    .any(|line| line.text.contains("Main chat")
                        && line.text.contains(state)
                        && line.text.contains("12s ago")),
                "{state}"
            );
        }
    }

    #[test]
    fn shell_output_matches_mock_rendered_bun_frames() {
        let shell = crate::shell::Shell {
            owner: "ses_shell_capture".into(),
            session: "Release plan".into(),
            label: "Main chat".into(),
            id: "sh_0f21…".into(),
            location: Some(ycoding_client::Location {
                directory: "/repo".into(),
                workspace_id: None,
            }),
            info: json!({"command":"bun test provider","status":"running","pid":48213,"file":"~/.ycoding/shell/sh_0f21.log","time":{"started":0}}),
        };
        let output = "$ bun test provider\n\n\nbun test v1.3.14\n\npackages/core/test/usage.test.ts:\n\n✓ records cache read counters   [2.11ms]\n\n✓ records cache write counters  [0.94ms]\n\n✗ returns 0 ratio when nothing read  [1.02ms]\n\n    expected: 0   received: undefined\n\n\n\n14 pass · 2 fail · 1 skip\n\n…streaming";
        for (width, now, want) in [
            (
                189,
                73000,
                crate::testing::fixture("shell-output-189x69.txt"),
            ),
            (
                220,
                73000,
                crate::testing::fixture("shell-output-220x69.txt"),
            ),
        ] {
            let frame = shell_frame(
                &shell,
                "",
                output,
                "",
                0,
                &Default::default(),
                (width, 69),
                now,
            );
            let rows = frame
                .lines
                .iter()
                .map(|l| format!("|{}", l.text.trim_end()))
                .collect::<Vec<_>>()
                .join("\n")
                + "\n";
            assert_eq!(rows, want);
        }
    }

    #[test]
    fn hidden_assistant_parts_do_not_reserve_empty_rows() {
        let app = App::new(
            ycoding_client::Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_a".into()),
        );
        assert!(message_lines(&app, &json!({"id":"msg_a","type":"assistant","content":[{"type":"tool","name":"subagent","state":{"status":"running"}}]}),(true,(false,false)),0,20,(None,None),&mut Default::default()).is_empty());
        let lines = message_lines(
            &app,
            &json!({"id":"msg_a","type":"assistant","content":[{"type":"tool","name":"decision","state":{"status":"completed","content":"secret"}},{"type":"text","text":"Reply"}]}),
            (true, (false, false)),
            0,
            70,
            (None, None),
            &mut Default::default(),
        );
        let text = lines
            .iter()
            .map(|line| line.text.trim())
            .filter(|text| !text.trim().is_empty() && !text.starts_with('╭'))
            .collect::<Vec<_>>();
        assert_eq!(text.len(), 3);
        assert!(text[0].starts_with('✓'), "{}", text[0]);
        assert!(text[0].contains("Decision · unknown provider · 0 questions"));
        assert!(text[0].ends_with("done"));
        assert_eq!(text[1..], ["╰─ YCoding", "Reply"]);
    }

    #[test]
    fn session_identity_resolves_agent_from_preview_messages_and_root_default() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_root".into()),
        );
        app.online = true;
        app.agents = vec![
            json!({"id": "god", "name": "God", "mode": "primary", "hidden": false}),
            json!({"id": "build", "name": "Build", "mode": "primary", "hidden": false}),
            json!({"id": "explore", "name": "Explore", "mode": "subagent", "hidden": false}),
        ];
        app.models = vec![json!({"providerID": "test", "id": "m1", "name": "Model 1"})];

        app.session_preview = Some(json!({
            "id": "ses_root",
            "agent": "god",
            "model": {"providerID": "test", "id": "m1"},
        }));
        let loading_identity = session_identity(&app);
        assert_eq!(
            loading_identity
                .agent
                .as_ref()
                .map(|(name, _)| name.as_str()),
            Some("God")
        );
        assert_eq!(loading_identity.model.as_deref(), Some("test/Model 1"));
        assert_eq!(session_status(&app, 0).label, "Loading session…");
        assert!(!crate::rail::visible(&app));

        app.session_preview = None;
        app.transcript.info = json!({"id": "ses_root", "title": "Root"});
        app.transcript.messages = vec![json!({
            "id": "msg_a1",
            "type": "assistant",
            "agent": "god",
            "content": []
        })];
        app.preferred_agents.insert(app.id.clone(), "god".into());
        let from_message = session_identity(&app);
        assert_eq!(
            from_message.agent.as_ref().map(|(name, _)| name.as_str()),
            Some("God")
        );
        assert!(from_message.pending.is_empty());

        app.preferred_agents.insert(app.id.clone(), "build".into());
        let pending_switch = session_identity(&app);
        assert_eq!(pending_switch.pending, vec!["→ Build".to_owned()]);

        app.preferred_agents.clear();
        app.transcript.messages.clear();
        let root_default = session_identity(&app);
        assert_eq!(
            root_default.agent.as_ref().map(|(name, _)| name.as_str()),
            Some("God")
        );

        app.transcript.info = json!({"id": "ses_child", "parentID": "ses_root", "title": "Child"});
        let child_without_agent = session_identity(&app);
        assert!(child_without_agent.agent.is_none());
    }
}

#[cfg(test)]
mod render_budget {
    use super::*;
    use serde_json::json;
    use std::time::Instant;

    const SIZE: (usize, usize) = (160, 50);
    const MESSAGES: usize = 400;

    fn assistant(session: &str, index: usize, completed: bool) -> Value {
        let body = format!(
            "## Step {index}\n\nThe parser keeps `Span` offsets stable while it **rewrites** the \
             token stream. Each pass:\n\n- reads the [design notes](https://example.test/{index})\n\
             - updates `apps/core/src/parse_{index}.rs:{index}`\n- reruns the focused tests\n\n\
             ```rust\nfn rewrite_{index}(tokens: &mut Vec<Token>) -> Result<(), Error> {{\n    \
             for token in tokens.iter_mut() {{\n        token.span = token.span.shift({index});\n    \
             }}\n    Ok(())\n}}\n```\n\n| file | change |\n| --- | --- |\n| parse.rs | +{index} |\n"
        );
        let mut message = json!({
            "id": format!("{session}_assistant_{index:04}"),
            "type": "assistant",
            "time": {"created": index as u64 * 1_000},
            "content": [
                {"type": "reasoning", "text": format!("Checking how pass {index} moves spans.")},
                {"type": "text", "text": body},
                {"type": "tool", "id": format!("{session}_call_{index}"), "name": "bash",
                 "time": {"created": index as u64 * 1_000, "completed": index as u64 * 1_000 + 400},
                 "state": {"status": "completed", "input": {"command": format!("cargo test parse_{index}")},
                           "content": [{"type": "text", "text": (0..12).map(|line| format!("test parse_{index}::case_{line} ... ok")).collect::<Vec<_>>().join("\n")}]}}
            ]
        });
        if completed {
            message["time"]["completed"] = json!(index as u64 * 1_000 + 900);
        } else {
            message["content"][1] = json!({"type": "text"});
        }
        message
    }

    fn snapshot(session: &str, parent: Option<&str>, seq: u64) -> Value {
        let mut messages = Vec::new();
        for index in 0..MESSAGES / 2 {
            messages.push(json!({
                "id": format!("{session}_user_{index:04}"), "type": "user",
                "text": format!("Please make pass {index} keep spans stable and explain the change."),
                "time": {"created": index as u64 * 1_000}
            }));
            messages.push(assistant(session, index, index + 1 < MESSAGES / 2));
        }
        json!({
            "sourceEpoch": "epoch_a",
            "session": {"id": session, "title": format!("Synthetic {session}"), "parentID": parent,
                        "location": {"directory": "/synthetic"}},
            "watermark": {"aggregateID": session, "seq": seq},
            "messages": messages,
        })
    }

    fn large_app() -> App {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_main".into()),
        );
        app.bind_connection(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            "epoch_a",
        );
        app.online = true;
        app.fresh = true;
        app.transcript.running = true;
        app.transcript.clock = Some(10_000_000);
        app.transcript
            .latest("ses_main", "epoch_a", snapshot("ses_main", None, 10))
            .unwrap();
        app
    }

    struct Report {
        label: &'static str,
        view: Vec<u64>,
        total: Vec<u64>,
        allocations: u64,
        bytes: u64,
        written: u64,
        built: usize,
    }

    impl Report {
        fn percentile(samples: &[u64], at: usize) -> f64 {
            let mut sorted = samples.to_vec();
            sorted.sort_unstable();
            let index = (sorted.len() * at).div_ceil(100).saturating_sub(1);
            sorted[index.min(sorted.len() - 1)] as f64 / 1_000_000.0
        }

        fn frames(&self) -> u64 {
            self.total.len() as u64
        }

        fn print(&self) {
            eprintln!(
                "render-budget {:<9} frames={:>3} total p50={:>7.3}ms p95={:>7.3}ms p99={:>7.3}ms | \
                 view p50={:>7.3}ms p95={:>7.3}ms p99={:>7.3}ms | allocs/frame={:>7} KiB/frame={:>8.1} | \
                 ansi B/frame={:>6} | layouts built={}",
                self.label,
                self.frames(),
                Self::percentile(&self.total, 50),
                Self::percentile(&self.total, 95),
                Self::percentile(&self.total, 99),
                Self::percentile(&self.view, 50),
                Self::percentile(&self.view, 95),
                Self::percentile(&self.view, 99),
                self.allocations / self.frames(),
                self.bytes as f64 / self.frames() as f64 / 1024.0,
                self.written / self.frames(),
                self.built,
            );
        }
    }

    fn measure(
        label: &'static str,
        app: &mut App,
        frames: usize,
        mut step: impl FnMut(&mut App, usize) -> (usize, usize),
    ) -> Report {
        let mut previous = Some(crate::ui::render(&frame(app, SIZE)));
        let built = app.transcript_layout.borrow().constructed;
        let mut report = Report {
            label,
            view: Vec::with_capacity(frames),
            total: Vec::with_capacity(frames),
            allocations: 0,
            bytes: 0,
            written: 0,
            built: 0,
        };
        for index in 0..frames {
            let (count, bytes) = crate::allocations::tally();
            let started = Instant::now();
            let size = step(app, index);
            let built = frame(app, size);
            let view = started.elapsed();
            let canvas = crate::ui::render(&built);
            let written = crate::ui::diff(previous.as_ref(), &canvas).len();
            let total = started.elapsed();
            let (after_count, after_bytes) = crate::allocations::tally();
            previous = Some(canvas);
            report.view.push(view.as_nanos() as u64);
            report.total.push(total.as_nanos() as u64);
            report.allocations += after_count - count;
            report.bytes += after_bytes - bytes;
            report.written += written as u64;
        }
        report.built = app.transcript_layout.borrow().constructed - built;
        report.print();
        report
    }

    fn delta(app: &mut App, text: &str) {
        let event = json!({
            "type": "session.text.delta", "sourceEpoch": "epoch_a",
            "data": {"sessionID": "ses_main", "assistantMessageID": format!("ses_main_assistant_{:04}", MESSAGES / 2 - 1),
                     "ordinal": 0, "delta": text}
        });
        app.transcript.event("ses_main", "epoch_a", &event);
    }

    #[test]
    fn large_transcript_frames_stay_within_budget() {
        let mut app = large_app();
        let idle = measure("idle", &mut app, 120, |_, _| SIZE);
        assert_eq!(idle.built, 0, "an unchanged transcript rebuilds no rows");

        let mut app = large_app();
        let scroll = measure("scroll", &mut app, 200, |app, index| {
            scroll(app, SIZE, index < 100, Some(3));
            SIZE
        });
        assert_eq!(scroll.built, 0, "scrolling inside the window reuses rows");

        let mut app = large_app();
        delta(
            &mut app,
            &assistant("ses_main", 0, true)["content"][1]["text"]
                .as_str()
                .unwrap()
                .repeat(4),
        );
        let streaming = measure("streaming", &mut app, 200, |app, index| {
            delta(app, &format!(" token{index}"));
            SIZE
        });
        assert_eq!(
            streaming.built, 200,
            "each delta rebuilds only the streaming message"
        );

        let mut app = large_app();
        let sizes = [(160, 50), (120, 40), (100, 30), (80, 24), (200, 60)];
        measure("resize", &mut app, 60, |_, index| {
            sizes[(index + 1) % sizes.len()]
        });

        let mut app = large_app();
        frame(&app, SIZE);
        app.switch("ses_child".into());
        app.transcript
            .latest(
                "ses_child",
                "epoch_a",
                snapshot("ses_child", Some("ses_main"), 20),
            )
            .unwrap();
        frame(&app, SIZE);
        let switch = measure("switch", &mut app, 60, |app, index| {
            app.switch(
                if index % 2 == 0 {
                    "ses_main"
                } else {
                    "ses_child"
                }
                .into(),
            );
            assert!(app.transcript.messages.len() >= MESSAGES);
            SIZE
        });
        assert!(
            switch.built <= 60,
            "switching back reuses the parked layout instead of rebuilding {} rows",
            switch.built
        );
    }

    #[test]
    fn overlay_slash_stays_hidden_while_a_modal_is_open() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/tmp/ycoding/modal-bleed".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Home,
        );
        app.draft.insert("/");
        app.slash = Some(0);

        let landing = frame(&app, (80, 24))
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(landing.contains("/ COMMANDS"));

        app.modal = Modal::DotThreads(crate::dialog::Select::default());
        let dots = frame(&app, (80, 24))
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(dots.contains("Dot threads"));
        assert!(!dots.contains("/ COMMANDS"));
        assert!(!dots.contains('┃'));

        app.modal = Modal::Keys(crate::dialog::keys::State::default());
        let keys = frame(&app, (80, 24))
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(keys.contains("Shortcuts"));
        assert!(!keys.contains("/ COMMANDS"));
        assert!(!keys.contains('┃'));
    }
}
