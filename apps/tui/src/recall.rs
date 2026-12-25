use crate::{
    chrome, dialog,
    terminal::{self, Hit, Ink, Line},
    wire,
};
use serde_json::Value;
use std::collections::HashMap;
use std::rc::Rc;
use ycoding_client::Client;
pub(crate) use ycoding_client::recall::Recall;

pub(crate) fn activation_ids(entry: &Value) -> impl Iterator<Item = &str> {
    entry["data"]["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| {
            item["kind"] == "skill"
                && item["method"] != "explicit"
                && matches!(wire::field(item, "stage"), Some("injected" | "restored"))
        })
        .filter_map(|item| wire::field(item, "activationMessageID"))
}

/// Where each receipt belongs, rebuilt only when the receipts change.
#[derive(Default)]
pub(crate) struct Places {
    stamp: (usize, usize, u64),
    unlinked: Vec<(u64, usize)>,
    linked: HashMap<String, Vec<(u64, usize)>>,
    activated: HashMap<String, Vec<usize>>,
    ids: HashMap<String, usize>,
}

impl Places {
    fn read(stamp: (usize, usize, u64), entries: &[Value]) -> Self {
        let mut places = Self {
            stamp,
            ..Self::default()
        };
        for (index, entry) in entries.iter().enumerate() {
            if entry["data"]["outcome"] == "restored"
                || (entry["data"]["outcome"] == "abstained" && !entry["cue"].is_object())
            {
                continue;
            }
            let created = entry["time"]["created"].as_u64().unwrap_or_default();
            match wire::field(&entry["cue"], "messageID") {
                Some(id) => places
                    .linked
                    .entry(id.to_owned())
                    .or_default()
                    .push((created, index)),
                None => places.unlinked.push((created, index)),
            }
            for id in activation_ids(entry) {
                places
                    .activated
                    .entry(id.to_owned())
                    .or_default()
                    .push(index);
            }
            if let Some(id) = wire::field(entry, "id") {
                places.ids.insert(id.to_owned(), index);
            }
        }
        places.unlinked.sort_unstable();
        places
    }
}

fn places(app: &crate::session::App) -> Rc<Places> {
    let entries = &app.recall.entries;
    let stamp = (
        entries.as_ptr() as usize,
        entries.len(),
        app.recall.revision(),
    );
    let mut cache = app.recall_places.borrow_mut();
    if cache.stamp != stamp {
        *cache = Rc::new(Places::read(stamp, entries));
    }
    cache.clone()
}

fn visible(message: &Value) -> bool {
    !matches!(wire::field(message, "type"), Some("system" | "synthetic"))
        || !crate::message::internal(message)
}

enum Run {
    Message(usize),
    Unlinked(std::ops::Range<usize>),
    Linked(String),
    Extra(usize),
}

/// Loaded messages and their receipts in reading order, addressed without copying the receipts, so its cost follows the loaded messages.
pub(crate) struct Sequence<'a> {
    messages: &'a [Value],
    entries: &'a [Value],
    places: Rc<Places>,
    runs: Vec<(usize, Run)>,
    len: usize,
}

impl<'a> Sequence<'a> {
    pub(crate) fn new(app: &'a crate::session::App) -> Self {
        let mut sequence = Self {
            messages: &app.transcript.messages,
            entries: &app.recall.entries,
            places: Rc::default(),
            runs: Vec::new(),
            len: 0,
        };
        let messages = sequence.messages;
        if app.recall.entries.is_empty() {
            for index in 0..messages.len() {
                sequence.push(Run::Message(index), 1);
            }
            return sequence;
        }
        sequence.places = places(app);
        let places = sequence.places.clone();
        let oldest = messages
            .iter()
            .filter(|message| visible(message))
            .filter_map(|message| message["time"]["created"].as_u64())
            .min();
        let latest = messages
            .iter()
            .scan(0, |latest, message| {
                *latest = message["time"]["created"]
                    .as_u64()
                    .map_or(*latest, |created| created.max(*latest));
                Some(*latest)
            })
            .collect::<Vec<_>>();
        let extras = sequence.activated(oldest, &latest);
        for slot in 0..=messages.len() {
            if let Some(index) = slot.checked_sub(1) {
                sequence.push(Run::Message(index), 1);
                if visible(&messages[index])
                    && let Some(id) = wire::field(&messages[index], "id")
                    && let Some(linked) = places.linked.get(id)
                {
                    sequence.push(Run::Linked(id.to_owned()), linked.len());
                }
            }
            if let Some(oldest) = oldest {
                let before = |bound: u64| {
                    places
                        .unlinked
                        .partition_point(|(created, _)| *created < bound)
                };
                let start = before(
                    slot.checked_sub(1)
                        .map_or(oldest, |index| latest[index].max(oldest)),
                );
                let end = latest
                    .get(slot)
                    .map_or(places.unlinked.len(), |bound| before(*bound));
                if start < end {
                    sequence.push(Run::Unlinked(start..end), end - start);
                }
            }
            for &(at, index) in &extras {
                if at == slot {
                    sequence.push(Run::Extra(index), 1);
                }
            }
        }
        sequence
    }

    fn activated(&self, oldest: Option<u64>, latest: &[u64]) -> Vec<(usize, usize)> {
        let mut extras = std::collections::BTreeSet::new();
        for message in self.messages {
            if message["type"] != "skill" {
                continue;
            }
            let Some(indices) =
                wire::field(message, "id").and_then(|id| self.places.activated.get(id))
            else {
                continue;
            };
            for &index in indices {
                let entry = &self.entries[index];
                let created = entry["time"]["created"].as_u64().unwrap_or_default();
                let linked = wire::field(&entry["cue"], "messageID");
                let at = linked.and_then(|id| {
                    self.messages
                        .iter()
                        .position(|message| wire::field(message, "id") == Some(id))
                });
                let placed = match linked {
                    Some(_) => at.is_some_and(|at| visible(&self.messages[at])),
                    None => oldest.is_some_and(|oldest| created >= oldest),
                };
                if !placed {
                    let slot = at.map_or_else(
                        || latest.partition_point(|bound| *bound <= created),
                        |at| at + 1,
                    );
                    extras.insert((slot, index));
                }
            }
        }
        extras.into_iter().collect()
    }

    fn push(&mut self, run: Run, count: usize) {
        self.runs.push((self.len, run));
        self.len += count;
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    pub(crate) fn get(&self, index: usize) -> &'a Value {
        let run = self.runs.partition_point(|(start, _)| *start <= index) - 1;
        let (start, run) = &self.runs[run];
        let offset = index - start;
        match run {
            Run::Message(message) => &self.messages[*message],
            Run::Unlinked(range) => &self.entries[self.places.unlinked[range.start + offset].1],
            Run::Linked(id) => &self.entries[self.places.linked[id][offset].1],
            Run::Extra(entry) => &self.entries[*entry],
        }
    }

    pub(crate) fn position(&self, id: &str) -> Option<usize> {
        let receipt = self.places.ids.get(id).copied();
        let created = receipt.map(|index| {
            self.entries[index]["time"]["created"]
                .as_u64()
                .unwrap_or_default()
        });
        self.runs.iter().rev().find_map(|(start, run)| match run {
            Run::Message(message) => {
                (wire::field(&self.messages[*message], "id") == Some(id)).then_some(*start)
            }
            Run::Unlinked(range) => {
                let found = self.places.unlinked[range.clone()]
                    .binary_search(&(created?, receipt?))
                    .ok()?;
                Some(start + found)
            }
            Run::Linked(message) => {
                let found = self.places.linked[message]
                    .iter()
                    .position(|(_, index)| Some(*index) == receipt)?;
                Some(start + found)
            }
            Run::Extra(entry) => (Some(*entry) == receipt).then_some(*start),
        })
    }
}

pub(crate) const PAGE: usize = 200;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Turn {
    #[default]
    Newest,
    Oldest,
    Before(String),
    From(String),
}

pub(crate) struct Listing<'a> {
    pub(crate) entries: Vec<(&'a Value, ycoding_client::recall::Summary)>,
    pub(crate) older: Option<Turn>,
    pub(crate) newer: Option<Turn>,
}

pub(crate) fn listing<'a>(app: &'a crate::session::App, turn: &Turn) -> Listing<'a> {
    let entries = &app.recall.entries;
    let at = |id: &str| {
        entries
            .iter()
            .position(|entry| wire::field(entry, "id") == Some(id))
    };
    let listed = |(index, entry): (usize, &'a Value)| {
        ycoding_client::recall::listed(entry).map(|summary| (index, entry, summary))
    };
    let forward = match turn {
        Turn::Oldest => Some(0),
        Turn::From(id) => at(id),
        Turn::Newest | Turn::Before(_) => None,
    };
    let page = match forward {
        Some(start) => entries
            .iter()
            .enumerate()
            .skip(start)
            .filter_map(listed)
            .take(PAGE)
            .collect::<Vec<_>>(),
        None => {
            let end = match turn {
                Turn::Before(id) => at(id).unwrap_or(entries.len()),
                _ => entries.len(),
            };
            let mut page = entries[..end]
                .iter()
                .enumerate()
                .rev()
                .filter_map(listed)
                .take(PAGE)
                .collect::<Vec<_>>();
            page.reverse();
            page
        }
    };
    let id = |entry: &Value| wire::field(entry, "id").map(str::to_owned);
    let older = page.first().and_then(|(first, entry, _)| {
        entries[..*first]
            .iter()
            .enumerate()
            .rev()
            .find_map(listed)
            .and_then(|_| id(entry))
            .map(Turn::Before)
    });
    let newer = page.last().and_then(|(last, _, _)| {
        entries
            .iter()
            .enumerate()
            .skip(last + 1)
            .find_map(listed)
            .and_then(|(_, entry, _)| id(entry))
            .map(Turn::From)
    });
    Listing {
        entries: page
            .into_iter()
            .map(|(_, entry, summary)| (entry, summary))
            .collect(),
        older,
        newer,
    }
}

#[cfg(test)]
pub(crate) fn resident_entries(app: &crate::session::App) -> impl Iterator<Item = &Value> {
    let sequence = Sequence::new(app);
    (0..sequence.len())
        .map(move |index| sequence.get(index))
        .filter(|item| {
            !app.transcript
                .messages
                .iter()
                .any(|message| std::ptr::eq(message, *item))
        })
}

pub(crate) fn lines(event: &Value, expanded: bool, withheld: bool, width: usize) -> Vec<Line> {
    if width == 0 {
        return Vec::new();
    }
    let Some(id) = wire::field(event, "id") else {
        return Vec::new();
    };
    let Some(summary) = ycoding_client::recall::summary(event) else {
        return Vec::new();
    };
    let hit = Hit::Toggle {
        message: id.into(),
        part: "recall".into(),
        target: "recall".into(),
    };
    let paint = |color| dialog::style(color, chrome::BACKGROUND, false);
    let disclosure = if expanded { "-" } else { "+" };
    let mut spans = if width >= 18 {
        vec![
            (paint(chrome::INFO), " ↺  ".into()),
            (paint(chrome::SUBDUED), format!("{disclosure}    ")),
        ]
    } else {
        let mut compact = vec![(paint(chrome::INFO), "↺".into())];
        if width >= 2 {
            compact.push((paint(chrome::SUBDUED), disclosure.into()));
        }
        if width >= 3 {
            compact.push((paint(chrome::TEXT), " ".into()));
        }
        compact
    };
    let prefix = spans
        .iter()
        .map(|(_, text): &(_, String)| terminal::cell_width(text))
        .sum::<usize>();
    let room = width - prefix;
    let meta_width = terminal::cell_width(&summary.meta);
    let title_width = terminal::cell_width(&summary.title);
    let show_meta = room > meta_width + title_width.min(8);
    let title = terminal::trim_cells(
        &summary.title,
        if show_meta {
            room - meta_width - 1
        } else {
            room
        },
    );
    let used = terminal::cell_width(&title);
    spans.push((paint(chrome::TEXT), title));
    if show_meta {
        spans.push((paint(chrome::SUBDUED), " ".repeat(room - used - meta_width)));
        spans.push((paint(chrome::SUBDUED), summary.meta));
    }
    let row = chrome::line(spans, width, chrome::BACKGROUND).action(hit);
    let mut lines = vec![row];
    if expanded {
        lines.push(Line::new("", Ink::Normal));
        let detail_width = width.saturating_sub(3).max(1);
        let inset = 5.min(detail_width / 3);
        for detail in ycoding_client::recall::details(event, withheld) {
            let toggle = detail.label == "withheld";
            let label = if toggle {
                if withheld { "-" } else { "+" }
            } else {
                &detail.label
            };
            let value = if label.is_empty() {
                detail.value
            } else {
                format!("{label} {}", detail.value)
            };
            for (index, part) in terminal::wrap(&value, detail_width - inset)
                .into_iter()
                .enumerate()
            {
                let mut spans = vec![(paint(chrome::TEXT), " ".repeat(inset))];
                if index == 0
                    && !label.is_empty()
                    && !toggle
                    && let Some(value) = part.strip_prefix(label)
                {
                    spans.push((paint(chrome::LABEL), label.into()));
                    spans.push((paint(chrome::SUBDUED), value.into()));
                } else {
                    let color = if label.is_empty() {
                        chrome::TEXT
                    } else {
                        chrome::SUBDUED
                    };
                    spans.push((paint(color), part));
                }
                let mut line = chrome::line(spans, 0, chrome::BACKGROUND);
                if toggle && index == 0 {
                    line = line.action(Hit::Toggle {
                        message: id.into(),
                        part: "recall-withheld".into(),
                        target: "recall".into(),
                    });
                }
                lines.push(line);
            }
        }
    }
    lines
}

pub(crate) async fn newest_rows(client: &Client, id: &str) -> Vec<Value> {
    ycoding_client::recall::read_newest(client, id, false)
        .await
        .unwrap_or_default()
}

pub(crate) async fn load(client: &Client, id: &str) -> std::io::Result<Recall> {
    let history = ycoding_client::recall::read_history(client, id, false)
        .await
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    compio::runtime::spawn_blocking(move || {
        let mut recall = Recall::with_gaps(history.older_left_out, history.incomplete);
        for row in &history.rows {
            recall.event(row);
        }
        recall
    })
    .await
    .map_err(|_| std::io::Error::other("Recall history could not be prepared"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use iocraft::Color;
    use serde_json::json;
    use unicode_width::UnicodeWidthStr;

    #[test]
    fn resident_recall_follows_loaded_history() {
        let mut app = crate::session::App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        app.recall.entries = vec![
            json!({"id":"old", "time":{"created":10}}),
            json!({"id":"linked", "time":{"created":15}, "cue":{"messageID":"current"}}),
            json!({"id":"new", "time":{"created":30}}),
            json!({"id":"orphan", "time":{"created":40}, "cue":{"messageID":"absent"}}),
        ];
        assert_eq!(resident_entries(&app).count(), 0);
        app.transcript.messages = vec![json!({"id":"current","type":"user","time":{"created":20}})];
        assert_eq!(
            resident_entries(&app)
                .map(|v| v["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["linked", "new"]
        );
        app.transcript
            .messages
            .insert(0, json!({"id":"past","type":"user","time":{"created":5}}));
        assert_eq!(resident_entries(&app).count(), 3);
        app.transcript.messages = vec![json!({"id":"after","type":"user","time":{"created":28}})];
        assert_eq!(
            resident_entries(&app)
                .map(|v| v["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["new"]
        );
        app.transcript.messages = vec![
            json!({"id":"checkpoint","type":"synthetic","metadata":{"compactionCheckpoint":{}},"time":{"created":1}}),
        ];
        app.recall.entries.push(
            json!({"id":"hidden-cue", "time":{"created":35}, "cue":{"messageID":"checkpoint"}}),
        );
        assert_eq!(resident_entries(&app).count(), 0);
        app.transcript
            .messages
            .push(json!({"id":"after","type":"user","time":{"created":28}}));
        assert_eq!(
            resident_entries(&app)
                .map(|v| v["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["new"]
        );
    }

    #[test]
    fn recall_draws_semantic_inks_and_keeps_the_disclosures_separate() {
        let event = json!({"id":"evt","data":{"trigger":"cue","outcome":"injected","elapsedMs":20,"injectedTokens":10,"items":[
            {"kind":"memory","id":"guide","stage":"injected","method":"bm25","source":{"id":"docs","revision":"r1"}},
            {"kind":"skill","id":"hidden-skill","stage":"rejected","method":"cue","source":{"id":"skills","revision":"r2"}}
        ]}});
        let width = 40;
        let render = |expanded, withheld, monochrome| {
            let frame = terminal::Frame {
                width,
                lines: lines(&event, expanded, withheld, width),
                cursor: None,
            };
            let buffer = if monochrome {
                crate::testing::monochrome(&frame)
            } else {
                crate::testing::grid(&frame)
            };
            (frame, buffer)
        };
        let (collapsed, buffer) = render(false, false, false);
        let glyph = buffer.cell((1, 0)).unwrap();
        let Color::Rgb { r, g, b } = glyph.fg else {
            panic!("recall marker has no RGB ink")
        };
        assert_eq!(glyph.symbol(), "↺");
        assert_eq!(chrome::INFO, crate::style::Color::Rgb { r, g, b });
        assert_eq!(buffer.cell((4, 0)).unwrap().symbol(), "+");
        assert_eq!(collapsed.lines.len(), 1);
        let (expanded, buffer) = render(true, false, true);
        assert_eq!(buffer.cell((4, 0)).unwrap().symbol(), "-");
        let withheld_hit = Hit::Toggle {
            message: "evt".into(),
            part: "recall-withheld".into(),
            target: "recall".into(),
        };
        assert_ne!(expanded.lines[0].hit, Some(withheld_hit.clone()));
        assert!(
            expanded
                .lines
                .iter()
                .any(|line| line.hit.as_ref() == Some(&withheld_hit)
                    && line.text.contains("+ 1 not injected"))
        );
        assert!(
            !expanded
                .lines
                .iter()
                .any(|line| line.text.contains("hidden-skill"))
        );
        let (diagnostics, _) = render(true, true, true);
        assert!(
            diagnostics
                .lines
                .iter()
                .any(|line| line.text.contains("hidden-skill"))
        );
    }

    #[test]
    fn recall_narrow_buffer_keeps_the_outcome_when_metadata_cannot_fit() {
        let event = json!({"id":"evt","data":{"trigger":"cue","outcome":"abstained","elapsedMs":20,"injectedTokens":0,"items":[]},"cue":{"kind":"path","subject":"src/main.rs"}});
        let width = 22;
        let frame = terminal::Frame {
            width,
            lines: lines(&event, false, false, width),
            cursor: None,
        };
        let buffer = crate::testing::monochrome(&frame);
        let row = (0..width as u16)
            .map(|x| buffer.cell((x, 0)).unwrap().symbol())
            .collect::<String>();
        assert!(row.contains("+"));
        assert!(row.contains("No match"), "{row}");
    }

    #[test]
    fn recall_summary_preserves_right_aligned_metadata_at_narrow_width() {
        let event = json!({"id":"evt","data":{"trigger":"prompt","outcome":"injected","items":[{"kind":"memory","id":"long-name-for-truncation","stage":"injected","method":"bm25","source":{"id":"fixture","revision":"r1"}}],"elapsedMs":25,"injectedTokens":35}});
        for width in [40, 60, 100] {
            let rows = lines(&event, false, false, width);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].text.width(), width);
            assert!(rows[0].text.ends_with("25 ms · ~35 tokens"));
        }
        for width in [1, 4, 12] {
            assert!(
                lines(&event, false, false, width)
                    .iter()
                    .all(|row| row.text.width() <= width)
            );
        }
    }
}
