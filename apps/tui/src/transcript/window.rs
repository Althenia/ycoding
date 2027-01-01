use super::*;
use std::ops::Range;
use ycoding_client::transcript::{FOLLOWING, Limit, Place, READING, stored, weight};

/// Each run of a Session that is not open.
pub(super) const PARKED: Limit = Limit {
    rows: 100,
    bytes: 1024 * 1024,
};
const READ_AHEAD: usize = 40;
const CHANGES: usize = 512;
/// How much the rows may grow by events before the limits are checked again.
pub(super) const GROWTH: usize = 1024 * 1024;
const REREADS: u8 = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Side {
    Older,
    Newer,
}

/// What became of a page the reader asked for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Placed {
    Shown,
    Missing,
    /// The history changed after the page was read, so it is read once more.
    Again,
    /// The reader no longer waits for this page.
    Ignored,
}

/// Which messages changed at which event, so a page read before the change can't bring them back.
#[derive(Default)]
pub(super) struct Changes {
    deleted: BTreeMap<String, u64>,
    edited: BTreeMap<String, u64>,
    reverted: u64,
    forgotten: u64,
}

impl Changes {
    pub(super) fn deleted(&mut self, id: &str, seq: u64) {
        Self::note(&mut self.deleted, &mut self.forgotten, id, seq);
    }

    pub(super) fn edited(&mut self, id: &str, seq: u64) {
        Self::note(&mut self.edited, &mut self.forgotten, id, seq);
    }

    pub(super) fn reverted(&mut self, seq: u64) {
        self.reverted = self.reverted.max(seq);
    }

    /// Events up to `seq` may have been missed.
    pub(super) fn missed(&mut self, seq: u64) {
        self.forgotten = self.forgotten.max(seq);
    }

    fn note(log: &mut BTreeMap<String, u64>, forgotten: &mut u64, id: &str, seq: u64) {
        let known = log.entry(id.to_owned()).or_default();
        *known = seq.max(*known);
        if log.len() > CHANGES
            && let Some((id, seq)) = log
                .iter()
                .min_by_key(|(_, seq)| **seq)
                .map(|(id, seq)| (id.clone(), *seq))
        {
            log.remove(&id);
            *forgotten = (*forgotten).max(seq);
        }
    }

    /// The deleted rows to leave out of a page, or nothing when the page has to be read again.
    fn check(&self, page: &Page<'_>, resident: &BTreeSet<&str>) -> Option<BTreeSet<String>> {
        let through = page.through.unwrap_or_default();
        if through < self.reverted.max(self.forgotten) {
            return None;
        }
        let ids = || {
            page.messages
                .iter()
                .filter_map(|message| field(message, "id"))
        };
        let after = |log: &BTreeMap<String, u64>, id| log.get(id).is_some_and(|&seq| seq > through);
        if ids().any(|id| !resident.contains(id) && after(&self.edited, id)) {
            return None;
        }
        Some(
            ids()
                .filter(|id| after(&self.deleted, id))
                .map(str::to_owned)
                .collect(),
        )
    }
}

/// One contiguous run of history. A mark names a row whose cursor is known. `loaded` says up to
/// which event a row read apart from the live rows is current.
#[derive(Default)]
pub(super) struct Rows {
    messages: Vec<Value>,
    before: Option<String>,
    after: Option<String>,
    compactions: Vec<Compaction>,
    older: BTreeSet<String>,
    marks: BTreeMap<String, String>,
    loaded: BTreeMap<String, u64>,
    by_id: bool,
}

pub(super) fn edge<'a>(
    rows: impl IntoIterator<Item = &'a Value>,
    marks: &BTreeMap<String, String>,
    by_id: bool,
) -> Option<String> {
    rows.into_iter().find_map(|message| {
        let id = field(message, "id")?;
        marks
            .get(id)
            .cloned()
            .or_else(|| (by_id && stored(message)).then(|| id.to_owned()))
    })
}

impl Rows {
    fn ids(&self) -> BTreeSet<&str> {
        self.messages
            .iter()
            .filter_map(|message| field(message, "id"))
            .collect()
    }

    fn page(page: &Page<'_>, deleted: &BTreeSet<String>) -> Self {
        let mut rows = Self {
            messages: page
                .messages
                .iter()
                .filter(|message| field(message, "id").is_none_or(|id| !deleted.contains(id)))
                .map(|message| page.resident(message))
                .collect(),
            before: page.before.map(str::to_owned),
            after: page.after.map(str::to_owned),
            compactions: page.compactions.clone(),
            ..Self::default()
        };
        rows.older = rows.ids().into_iter().map(str::to_owned).collect();
        page.mark(&mut rows.marks);
        rows.settle();
        rows.stamp(page.through);
        rows
    }

    /// Records up to which event the rows without a stamp are current.
    fn stamp(&mut self, through: Option<u64>) {
        for message in &self.messages {
            if let Some(id) = field(message, "id")
                && !self.loaded.contains_key(id)
            {
                self.loaded
                    .insert(id.to_owned(), through.unwrap_or_default());
            }
        }
    }

    fn edge(&self, index: usize) -> Option<String> {
        edge(&self.messages[index..=index], &self.marks, self.by_id)
    }

    fn cut_older(&mut self, index: usize) {
        self.before = self.edge(index);
        self.messages.drain(..index);
        self.settle();
        self.compactions.retain(|record| record.after.is_some());
    }

    fn cut_newer(&mut self, index: usize) {
        self.after = self.edge(index);
        self.messages.truncate(index + 1);
        self.settle();
    }

    fn settle(&mut self) {
        let ids: BTreeSet<_> = self.ids().into_iter().map(str::to_owned).collect();
        self.older.retain(|id| ids.contains(id));
        self.marks.retain(|id, _| ids.contains(id));
        self.loaded.retain(|id, _| ids.contains(id));
        self.compactions
            .retain(|record| record.after.as_ref().is_none_or(|id| ids.contains(id)));
    }

    /// Appends the live rows once this run has reached them.
    fn join(&mut self, tail: Rows) {
        let live: BTreeSet<_> = tail.ids().into_iter().map(str::to_owned).collect();
        self.messages
            .retain(|message| field(message, "id").is_none_or(|id| !live.contains(id)));
        self.loaded.retain(|id, _| !live.contains(id));
        self.loaded.extend(tail.loaded);
        self.older = self
            .messages
            .iter()
            .filter_map(|message| field(message, "id").map(str::to_owned))
            .chain(tail.older)
            .collect();
        let known: BTreeSet<_> = self
            .compactions
            .iter()
            .filter_map(|record| field(&record.message, "id").map(str::to_owned))
            .collect();
        self.messages.extend(tail.messages);
        self.compactions.extend(
            tail.compactions
                .into_iter()
                .filter(|record| field(&record.message, "id").is_none_or(|id| !known.contains(id))),
        );
        self.marks.extend(tail.marks);
        self.after = None;
    }

    fn touches(&self, other: &Rows) -> bool {
        let ids = self.ids();
        other
            .messages
            .iter()
            .any(|message| field(message, "id").is_some_and(|id| ids.contains(id)))
    }

    /// The part to keep: rows nearest to `reader` until the limit is reached. The newest side only
    /// goes when `far` allows this run to end before the live rows. The reader's own row and one
    /// neighbour on the side being read stay whatever their size, so a huge row can be passed.
    fn plan(&self, limit: Limit, reader: usize, far: bool, toward: Option<Side>) -> Range<usize> {
        let all = 0..self.messages.len();
        let weights: Vec<_> = self.messages.iter().map(weight).collect();
        if all.is_empty()
            || (all.len() <= limit.rows && weights.iter().sum::<usize>() <= limit.bytes)
        {
            return all;
        }
        let (rows, most) = (limit.rows / 4 * 3, limit.bytes / 4 * 3);
        let mut keep = reader..if far { reader + 1 } else { all.end };
        let mut bytes: usize = weights[keep.clone()].iter().sum();
        let (mut older, mut newer) = (keep.start > 0, keep.end < all.end);
        let mut owed = toward.filter(|side| match side {
            Side::Older => older,
            Side::Newer => newer,
        });
        while older || newer {
            let up = match owed {
                Some(side) => side == Side::Older,
                None => older && (!newer || reader - keep.start < keep.end - reader),
            };
            let index = if up { keep.start - 1 } else { keep.end };
            if owed.take().is_none() && (keep.len() >= rows || bytes + weights[index] > most) {
                if up {
                    older = false;
                } else {
                    newer = false;
                }
                continue;
            }
            bytes += weights[index];
            if up {
                keep.start = index;
                older = index > 0;
            } else {
                keep.end = index + 1;
                newer = keep.end < all.end;
            }
        }
        self.snap(keep, reader)
    }

    /// Moves both ends to rows the service can read on from.
    fn snap(&self, keep: Range<usize>, reader: usize) -> Range<usize> {
        let known = |index: &usize| self.edge(*index).is_some();
        let start = if keep.start == 0 {
            0
        } else {
            (keep.start..=reader)
                .find(known)
                .or_else(|| (0..keep.start).rev().find(known))
                .unwrap_or(0)
        };
        let last = self.messages.len() - 1;
        let end = if keep.end > last {
            last
        } else {
            (reader..keep.end)
                .rev()
                .find(known)
                .or_else(|| (keep.end..last).find(known))
                .unwrap_or(last)
        };
        start..end + 1
    }

    fn keep(&mut self, range: Range<usize>) {
        if range.end < self.messages.len() {
            self.cut_newer(range.end - 1);
        }
        if range.start > 0 {
            self.cut_older(range.start);
        }
    }

    fn last(&self) -> usize {
        self.messages.len().saturating_sub(1)
    }

    fn follow(&mut self, limit: Limit) {
        let range = self.plan(limit, self.last(), false, None);
        self.keep(range);
    }

    /// Copies the newest rows that fit `limit`.
    fn newest(&self, limit: Limit) -> Self {
        let range = self.plan(limit, self.last(), false, None);
        let mut tail = Self {
            messages: self.messages[range.clone()].to_vec(),
            before: self.before.clone(),
            after: None,
            compactions: self.compactions.clone(),
            older: self.older.clone(),
            marks: self.marks.clone(),
            loaded: self.loaded.clone(),
            by_id: self.by_id,
        };
        if range.start > 0 {
            tail.cut_older(0);
        }
        tail
    }
}

impl Transcript {
    fn exchange(&mut self, rows: &mut Rows) {
        std::mem::swap(&mut self.messages, &mut rows.messages);
        std::mem::swap(&mut self.before, &mut rows.before);
        std::mem::swap(&mut self.after, &mut rows.after);
        std::mem::swap(&mut self.compactions, &mut rows.compactions);
        std::mem::swap(&mut self.older, &mut rows.older);
        std::mem::swap(&mut self.marks, &mut rows.marks);
        std::mem::swap(&mut self.loaded, &mut rows.loaded);
        self.bump_revision();
    }

    fn take_rows(&mut self) -> Rows {
        let mut rows = Rows {
            by_id: self.bounded,
            ..Rows::default()
        };
        self.exchange(&mut rows);
        rows
    }

    /// Runs `change` against the newest rows, wherever the reader is.
    pub(super) fn live<T>(&mut self, change: impl FnOnce(&mut Self) -> T) -> T {
        let Some(mut tail) = self.tail.take() else {
            return change(self);
        };
        self.exchange(&mut tail);
        let result = change(self);
        self.exchange(&mut tail);
        self.tail = Some(tail);
        result
    }

    /// Whether the reader is in rows that end before the newest ones.
    pub fn away(&self) -> bool {
        self.tail.is_some()
    }

    /// The newest rows, also while the reader is far above them.
    pub fn newest(&self) -> &[Value] {
        self.tail
            .as_ref()
            .map_or(&self.messages, |tail| &tail.messages)
    }

    /// Where the messages before the newest rows end.
    pub fn before_newest(&self) -> Option<&str> {
        self.tail
            .as_ref()
            .map_or(&self.before, |tail| &tail.before)
            .as_deref()
    }

    pub fn older_than_newest(&self) -> bool {
        self.before_newest().is_some()
    }

    pub(super) fn newest_compactions(&self) -> &[Compaction] {
        self.tail
            .as_ref()
            .map_or(&self.compactions, |tail| &tail.compactions)
    }

    pub fn return_to_latest(&mut self) {
        self.anchor = None;
        self.drop_away();
    }

    pub(super) fn drop_away(&mut self) {
        self.wanted = None;
        if let Some(mut tail) = self.tail.take() {
            self.exchange(&mut tail);
        }
    }

    /// Replaces the live rows with a page that no longer meets them while the reader keeps theirs.
    pub(super) fn set_aside(
        &mut self,
        build: impl FnOnce(&mut Self) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut kept = self.take_rows();
        kept.stamp(self.through);
        let result = build(self);
        let tail = self.take_rows();
        self.exchange(&mut kept);
        result?;
        self.after = None;
        self.tail = Some(Box::new(tail));
        self.reread();
        Ok(())
    }

    /// Reads the rows around the reader again unless they already wait for another place.
    pub(super) fn reread(&mut self) {
        if self.wanted.is_none() {
            self.wanted = self
                .anchor
                .as_ref()
                .filter(|anchor| anchor.id != HISTORY_STATUS)
                .map(|anchor| Place::Around(anchor.id.clone()));
        }
    }

    /// Applies the limits and returns to the live rows once the reader follows them again.
    pub fn settle(&mut self) {
        if self.anchor.is_none() && self.wanted.is_none() && self.tail.is_some() {
            self.return_to_latest();
            self.grown = GROWTH;
        }
        if self.grown < GROWTH {
            return;
        }
        self.grown = 0;
        let limit = if self.anchor.is_some() {
            READING
        } else {
            FOLLOWING
        };
        self.fit(limit, FOLLOWING);
    }

    pub(super) fn fit(&mut self, reading: Limit, following: Limit) {
        let toward = self.toward.take();
        let mut rows = self.take_rows();
        let reader = match &self.anchor {
            None => rows.last(),
            Some(anchor) if anchor.id == HISTORY_STATUS => 0,
            Some(anchor) => rows
                .messages
                .iter()
                .position(|message| field(message, "id") == Some(&anchor.id))
                .unwrap_or(rows.last()),
        };
        let far = self.bounded && self.anchor.is_some();
        let range = rows.plan(reading, reader, far, toward);
        if range.end < rows.messages.len() {
            if self.tail.is_none() {
                self.tail = Some(Box::new(rows.newest(following)));
                rows.stamp(self.through);
            }
            self.held = self.anchor.as_ref().map(|anchor| anchor.id.clone());
        }
        rows.keep(range);
        self.exchange(&mut rows);
        if let Some(tail) = &mut self.tail {
            tail.follow(following);
        }
    }

    /// The decoded bytes of every message kept here.
    pub fn resident_bytes(&self) -> usize {
        self.messages
            .iter()
            .chain(self.tail.iter().flat_map(|tail| &tail.messages))
            .map(weight)
            .sum()
    }

    /// The next place to read without being asked: one the reader jumped to, or the page below them.
    pub fn next_read(&self) -> Option<Place> {
        if self.stalled {
            return None;
        }
        if let Some(place) = &self.wanted {
            return Some(place.clone());
        }
        let after = self.after.as_ref().filter(|_| self.tail.is_some())?;
        let anchor = self.anchor.as_ref()?;
        if self.held.as_ref() == Some(&anchor.id) {
            return None;
        }
        let below = self
            .messages
            .iter()
            .rev()
            .take(READ_AHEAD)
            .any(|message| field(message, "id") == Some(&anchor.id));
        below.then(|| Place::After(after.clone()))
    }

    pub fn want(&mut self, place: Place) {
        self.wanted = Some(place);
        self.stalled = false;
        self.rereads = 0;
    }

    /// Whether the reader still waits for the page read at `place`.
    pub fn expects(&self, place: &Place) -> bool {
        match place {
            Place::After(cursor) if self.wanted.as_ref() != Some(place) => {
                self.tail.is_some() && self.after.as_ref() == Some(cursor)
            }
            place => self.wanted.as_ref() == Some(place),
        }
    }

    /// Forgets a jump the reader no longer waits for.
    pub fn cancel_jump(&mut self) {
        if matches!(
            self.wanted,
            Some(Place::Oldest | Place::Before(_) | Place::Search { .. })
        ) {
            self.wanted = None;
        }
    }

    /// Waits for the next snapshot before it reads again. The reader's place is only given up when
    /// it can't be read twice in a row.
    pub fn read_failed(&mut self) {
        let lost = matches!(self.wanted, Some(Place::Around(_)));
        if lost && std::mem::replace(&mut self.lost, true) {
            self.return_to_latest();
        } else if !lost {
            self.wanted = None;
        }
        self.rereads = 0;
        self.stalled = true;
    }

    /// The rows to leave out of `page`, or nothing when it has to be read again.
    pub(super) fn overtaken(&mut self, page: &Page<'_>) -> io::Result<Option<BTreeSet<String>>> {
        let resident = self
            .newest()
            .iter()
            .filter_map(|message| field(message, "id"))
            .collect();
        let checked = self.changes.check(page, &resident);
        if checked.is_some() {
            self.rereads = 0;
        } else {
            self.rereads += 1;
            if self.rereads > REREADS {
                return Err(io::Error::other(
                    "the history kept changing while it was read",
                ));
            }
        }
        Ok(checked)
    }

    /// Adds the page below the reader's rows and joins the live rows when it reaches them.
    pub fn newer(
        &mut self,
        session: &str,
        epoch: &str,
        cursor: &str,
        snapshot: &Value,
    ) -> io::Result<bool> {
        if self.after.as_deref() != Some(cursor) || self.epoch != epoch || self.tail.is_none() {
            return Ok(false);
        }
        let page = Page::parse(snapshot, session, epoch)?;
        if page.head_unchanged || page.after == Some(cursor) {
            return Err(io::Error::other("the history cursor did not advance"));
        }
        let Some(deleted) = self.overtaken(&page)? else {
            return Ok(false);
        };
        let mut incoming = Rows::page(&page, &deleted);
        let live = self.tail.as_ref().expect("live rows");
        let meets = incoming.touches(live);
        if !meets && incoming.after.is_none() {
            self.stalled = true;
            return Ok(false);
        }
        let mut rows = self.take_rows();
        let last = rows
            .messages
            .last()
            .and_then(|message| field(message, "id").map(str::to_owned));
        let seen: BTreeSet<_> = rows.ids().into_iter().map(str::to_owned).collect();
        incoming
            .messages
            .retain(|message| field(message, "id").is_some_and(|id| !seen.contains(id)));
        for record in &mut incoming.compactions {
            record.after = record.after.take().or_else(|| last.clone());
        }
        rows.messages.append(&mut incoming.messages);
        rows.compactions.append(&mut incoming.compactions);
        rows.older.append(&mut incoming.older);
        rows.marks.append(&mut incoming.marks);
        for (id, through) in incoming.loaded {
            rows.loaded.entry(id).or_insert(through);
        }
        rows.after = incoming.after;
        if meets {
            rows.join(*self.tail.take().expect("live rows"));
        }
        self.exchange(&mut rows);
        self.stalled = false;
        self.lost = false;
        self.toward = Some(Side::Newer);
        self.grown = GROWTH;
        Ok(true)
    }

    /// Shows a page from anywhere in the history and keeps the newest rows live.
    pub fn place(
        &mut self,
        session: &str,
        epoch: &str,
        place: &Place,
        snapshot: &Value,
    ) -> io::Result<Placed> {
        if self.wanted.as_ref() != Some(place) || self.epoch != epoch {
            return Ok(Placed::Ignored);
        }
        let page = Page::parse(snapshot, session, epoch)?;
        let Some(deleted) = self.overtaken(&page)? else {
            return Ok(Placed::Again);
        };
        self.wanted = None;
        let mut rows = Rows::page(&page, &deleted);
        if page.head_unchanged || rows.messages.is_empty() {
            return Ok(Placed::Missing);
        }
        let previous = self.take_rows();
        let tail = self.tail.take().map_or(previous, |tail| *tail);
        if rows.touches(&tail) {
            rows.join(tail);
        } else {
            self.tail = Some(Box::new(tail));
        }
        self.exchange(&mut rows);
        self.stalled = false;
        self.lost = false;
        self.held = None;
        self.grown = GROWTH;
        Ok(Placed::Shown)
    }

    /// Takes one message out and keeps both ends and the reader's place on rows that remain.
    pub(super) fn remove(&mut self, id: &str) {
        let Some(index) = self
            .messages
            .iter()
            .position(|message| field(message, "id") == Some(id))
        else {
            return;
        };
        self.messages.remove(index);
        self.bump_revision();
        self.older.remove(id);
        self.promoted.remove(id);
        self.loaded.remove(id);
        self.marks.remove(id);
        if self.before.as_deref() == Some(id) {
            self.before = edge(&self.messages[index..], &self.marks, self.bounded);
        }
        if self.after.as_deref() == Some(id) {
            self.after = edge(
                self.messages[..index].iter().rev(),
                &self.marks,
                self.bounded,
            );
        }
        if self.anchor.as_ref().is_some_and(|anchor| anchor.id == id) {
            self.anchor = self
                .messages
                .get(index)
                .or_else(|| self.messages.last())
                .and_then(|message| field(message, "id"))
                .map(|id| Anchor {
                    id: id.to_owned(),
                    line: 0,
                });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPOCH: &str = "epoch_a";

    fn page(rows: Range<usize>, total: usize) -> Value {
        let mut page = json!({"sourceEpoch":EPOCH,"session":{"id":"ses_a"},
            "watermark":{"aggregateID":"ses_a","seq":total},
            "messages":rows.clone().map(|row| json!({"id":format!("msg_{row:05}"),"type":"user",
                "text":format!("message {row}")})).collect::<Vec<_>>()});
        if rows.start > 0 {
            page["before"] = json!(rows.start.to_string());
        }
        if rows.end < total {
            page["after"] = json!((rows.end - 1).to_string());
        }
        page
    }

    fn answer(place: &Place, total: usize) -> Value {
        let row = |cursor: &String| cursor.trim_start_matches("msg_").parse::<usize>().unwrap();
        page(
            match place {
                Place::Newest => total.saturating_sub(100)..total,
                Place::Oldest => 0..100.min(total),
                Place::Before(cursor) => row(cursor).saturating_sub(100)..row(cursor),
                Place::After(cursor) => row(cursor) + 1..(row(cursor) + 101).min(total),
                Place::Around(message) => {
                    row(message).saturating_sub(50)..(row(message) + 50).min(total)
                }
                Place::Search { .. } => unreachable!(),
            },
            total,
        )
    }

    fn opened(total: usize) -> Transcript {
        let mut transcript = Transcript {
            bounded: true,
            ..Transcript::default()
        };
        transcript
            .latest("ses_a", EPOCH, answer(&Place::Newest, total))
            .unwrap();
        transcript
    }

    fn read_up(transcript: &mut Transcript, total: usize) {
        let first = field(&transcript.messages[0], "id").unwrap().to_owned();
        transcript.anchor = Some(Anchor { id: first, line: 0 });
        let cursor = transcript.before.clone().unwrap();
        let page = answer(&Place::Before(cursor.clone()), total);
        assert!(transcript.older("ses_a", EPOCH, &cursor, page).unwrap());
        transcript.settle();
    }

    fn follow_reads(transcript: &mut Transcript, total: usize) {
        while let Some(place) = transcript.next_read() {
            let page = answer(&place, total);
            match &place {
                Place::After(cursor) => {
                    transcript.newer("ses_a", EPOCH, cursor, &page).unwrap();
                }
                place => {
                    transcript.place("ses_a", EPOCH, place, &page).unwrap();
                }
            }
            transcript.settle();
        }
    }

    fn assert_run(transcript: &Transcript) {
        let ids = transcript
            .messages
            .iter()
            .map(|message| field(message, "id").unwrap().to_owned())
            .collect::<Vec<_>>();
        let first = ids[0][4..].parse::<usize>().unwrap();
        assert_eq!(
            ids,
            (first..first + ids.len())
                .map(|row| format!("msg_{row:05}"))
                .collect::<Vec<_>>(),
            "every row once and in order"
        );
        assert!(transcript.messages.len() <= READING.rows + PAGE);
        assert!(transcript.newest().len() <= READING.rows + PAGE);
        if let Some(anchor) = &transcript.anchor {
            assert!(ids.contains(&anchor.id), "the reader's row stays loaded");
        }
    }

    #[test]
    fn reading_ten_thousand_messages_up_and_down_keeps_a_bounded_run_and_the_live_rows() {
        let mut total = 10_000;
        let mut transcript = opened(total);
        while transcript.before.is_some() {
            read_up(&mut transcript, total);
            assert_run(&transcript);
        }
        assert!(transcript.away());
        assert_eq!(field(&transcript.messages[0], "id"), Some("msg_00000"));

        total += 1;
        let live = json!({"type":"session.step.started","sourceEpoch":EPOCH,
            "durable":{"aggregateID":"ses_a","seq":total},
            "data":{"sessionID":"ses_a","assistantMessageID":"msg_10000"}});
        assert_eq!(transcript.event("ses_a", EPOCH, &live), Event::Applied);
        assert_eq!(
            transcript.newest().last().unwrap()["id"],
            "msg_10000",
            "live rows arrive while the reader is far above"
        );
        assert_ne!(transcript.messages.last().unwrap()["id"], "msg_10000");

        while transcript.away() {
            let last = field(transcript.messages.last().unwrap(), "id")
                .unwrap()
                .to_owned();
            transcript.anchor = Some(Anchor { id: last, line: 0 });
            follow_reads(&mut transcript, total);
            assert_run(&transcript);
        }
        assert_eq!(transcript.messages.last().unwrap()["id"], "msg_10000");
        assert!(transcript.after.is_none() && transcript.before.is_some());
    }

    #[test]
    fn a_reader_surrounded_by_stored_notices_can_page_in_both_directions() {
        for kind in ["skill", "agent-switched", "model-switched"] {
            let mut latest = page(0..100, 100);
            for row in latest["messages"].as_array_mut().unwrap() {
                row["type"] = json!(kind);
            }
            let mut transcript = Transcript {
                bounded: true,
                ..Transcript::default()
            };
            transcript.latest("ses_a", EPOCH, latest).unwrap();
            transcript.anchor = Some(Anchor {
                id: "msg_00050".into(),
                line: 0,
            });
            transcript.fit(
                Limit {
                    rows: 12,
                    bytes: READING.bytes,
                },
                FOLLOWING,
            );
            assert!(transcript.messages.len() <= 12);
            assert_eq!(
                transcript.before.as_deref(),
                Some(first(&transcript).as_str())
            );
            assert_eq!(
                transcript.after.as_deref(),
                Some(last(&transcript).as_str())
            );
            assert_run(&transcript);
        }
    }

    #[test]
    fn jumps_reach_the_first_message_in_one_read_and_return_to_the_live_rows() {
        let total = 100_000;
        let mut transcript = opened(total);
        transcript.want(Place::Oldest);
        let place = transcript.next_read().unwrap();
        assert!(
            transcript
                .place("ses_a", EPOCH, &place, &answer(&place, total))
                .unwrap()
                == Placed::Shown
        );
        assert_eq!(field(&transcript.messages[0], "id"), Some("msg_00000"));
        assert_eq!(transcript.before, None);
        transcript.anchor = Some(Anchor {
            id: "msg_00000".into(),
            line: 0,
        });
        transcript.settle();
        assert_eq!(transcript.next_read(), None);
        transcript.anchor = None;
        transcript.settle();
        assert!(!transcript.away());
        assert_eq!(transcript.messages.last().unwrap()["id"], "msg_99999");
    }

    #[test]
    fn a_reader_keeps_their_row_when_a_burst_or_a_restart_moves_the_newest_page_past_it() {
        for epoch in [EPOCH, "epoch_b"] {
            let mut transcript = opened(1_000);
            transcript.anchor = Some(Anchor {
                id: "msg_00950".into(),
                line: 3,
            });
            let mut newest = answer(&Place::Newest, 1_400);
            newest["sourceEpoch"] = json!(epoch);
            transcript.latest("ses_a", epoch, newest).unwrap();
            transcript.settle();
            assert!(transcript.find("msg_00950").is_some());
            assert_eq!(transcript.newest().last().unwrap()["id"], "msg_01399");
            let place = transcript.next_read().unwrap();
            assert_eq!(place, Place::Around("msg_00950".into()));
            let mut around = answer(&place, 1_400);
            around["sourceEpoch"] = json!(epoch);
            assert_eq!(
                transcript.place("ses_a", epoch, &place, &around).unwrap(),
                Placed::Shown
            );
            transcript.settle();
            assert_run(&transcript);
            assert_eq!(
                transcript.anchor,
                Some(Anchor {
                    id: "msg_00950".into(),
                    line: 3
                })
            );
        }
    }

    #[test]
    fn a_failed_read_waits_for_a_snapshot_and_a_lost_row_returns_to_the_live_rows() {
        let mut transcript = opened(1_000);
        transcript.anchor = Some(Anchor {
            id: "msg_00950".into(),
            line: 0,
        });
        transcript
            .latest("ses_a", EPOCH, answer(&Place::Newest, 1_400))
            .unwrap();
        transcript.read_failed();
        assert_eq!(transcript.next_read(), None, "no read in a loop");
        assert!(transcript.find("msg_00950").is_some());
        transcript
            .latest("ses_a", EPOCH, answer(&Place::Newest, 1_401))
            .unwrap();
        assert!(transcript.next_read().is_some());
        transcript.read_failed();
        assert!(!transcript.away() && transcript.anchor.is_none());
        assert_eq!(transcript.messages.last().unwrap()["id"], "msg_01400");
    }

    #[test]
    fn a_deleted_message_leaves_the_rows_above_and_the_live_rows() {
        let mut transcript = opened(1_000);
        transcript.want(Place::Oldest);
        let place = Place::Oldest;
        transcript
            .place("ses_a", EPOCH, &place, &answer(&place, 1_000))
            .unwrap();
        let removed = |id: &str, seq: u64| {
            json!({"type":"session.input.deleted","sourceEpoch":EPOCH,
                "durable":{"aggregateID":"ses_a","seq":seq},"data":{"sessionID":"ses_a","inputID":id}})
        };
        transcript.event("ses_a", EPOCH, &removed("msg_00010", 1_001));
        transcript.event("ses_a", EPOCH, &removed("msg_00990", 1_002));
        assert!(transcript.find("msg_00010").is_none());
        assert!(transcript.find("msg_00990").is_none());
    }

    const HUGE: usize = 5 * 1024 * 1024;

    fn huge(rows: Range<usize>, total: usize) -> Value {
        let mut value = page(rows, total);
        for message in value["messages"].as_array_mut().unwrap() {
            *message = json!({"id":message["id"],"type":"assistant","time":{"created":1,"completed":2},
                "content":[{"type":"tool","id":"call","name":"read","state":{"status":"completed",
                    "content":[{"type":"text","text":"x".repeat(HUGE)}]}}]});
        }
        value
    }

    fn durable(kind: &str, seq: u64, mut data: Value) -> Value {
        data["sessionID"] = json!("ses_a");
        json!({"type":kind,"sourceEpoch":EPOCH,"created":seq,
            "durable":{"aggregateID":"ses_a","seq":seq},"data":data})
    }

    fn deleted(id: &str, seq: u64) -> Value {
        durable("session.input.deleted", seq, json!({"inputID":id}))
    }

    fn first(transcript: &Transcript) -> String {
        field(&transcript.messages[0], "id").unwrap().to_owned()
    }

    fn last(transcript: &Transcript) -> String {
        field(transcript.messages.last().unwrap(), "id")
            .unwrap()
            .to_owned()
    }

    fn assert_bounded(transcript: &Transcript, oversized: usize) {
        let bytes = transcript.resident_bytes();
        let most = READING.bytes + FOLLOWING.bytes + oversized * (HUGE + 4096);
        assert!(bytes <= most, "{bytes} of {most} bytes");
    }

    #[test]
    fn every_huge_row_is_reached_both_ways_within_one_byte_limit() {
        let total = 12;
        let mut transcript = Transcript {
            bounded: true,
            ..Transcript::default()
        };
        transcript
            .latest("ses_a", EPOCH, huge(total - 1..total, total))
            .unwrap();
        for row in (0..total - 1).rev() {
            transcript.anchor = Some(Anchor {
                id: first(&transcript),
                line: 0,
            });
            let cursor = transcript.before.clone().unwrap();
            let above = huge(row..row + 1, total);
            assert!(transcript.older("ses_a", EPOCH, &cursor, above).unwrap());
            transcript.settle();
            assert_eq!(first(&transcript), format!("msg_{row:05}"));
            assert_bounded(&transcript, 1);
        }
        assert!(transcript.before.is_none() && transcript.away());
        let mut row = 0;
        while row + 1 < total {
            transcript.anchor = Some(Anchor {
                id: format!("msg_{row:05}"),
                line: 0,
            });
            let mut reads = 0;
            while let Some(Place::After(cursor)) = transcript.next_read() {
                let at = cursor.trim_start_matches("msg_").parse::<usize>().unwrap() + 1;
                transcript
                    .newer("ses_a", EPOCH, &cursor, &huge(at..at + 1, total))
                    .unwrap();
                transcript.settle();
                assert_bounded(&transcript, 1);
                reads += 1;
                assert!(reads < total, "no endless reading below one row");
            }
            row += 1;
            assert!(
                transcript.find(&format!("msg_{row:05}")).is_some(),
                "row {row} is reached"
            );
        }
    }

    #[test]
    fn a_burst_of_large_results_stays_within_the_limit_while_the_reader_is_far_above() {
        let total = 1_000;
        let mut transcript = opened(total);
        while !transcript.away() {
            read_up(&mut transcript, total);
        }
        let reader = transcript.anchor.clone();
        let mut seq = total as u64;
        for row in 0..60 {
            let id = format!("msg_{:05}", total + row);
            for (kind, data) in [
                ("session.step.started", json!({})),
                (
                    "session.tool.input.started",
                    json!({"callID":"call","name":"read"}),
                ),
                (
                    "session.tool.success",
                    json!({"callID":"call","content":[{"type":"text","text":"x".repeat(1024 * 1024)}]}),
                ),
            ] {
                seq += 1;
                let mut data = data;
                data["assistantMessageID"] = json!(id);
                transcript.event("ses_a", EPOCH, &durable(kind, seq, data));
                transcript.settle();
                assert!(
                    transcript.resident_bytes() <= READING.bytes + FOLLOWING.bytes + 2 * GROWTH
                );
            }
        }
        assert_eq!(transcript.newest().last().unwrap()["id"], "msg_01059");
        assert_eq!(transcript.anchor, reader);
        assert!(transcript.find(&reader.unwrap().id).is_some());
        transcript.park();
        assert!(transcript.resident_bytes() <= 2 * PARKED.bytes + 2 * GROWTH);
    }

    #[test]
    fn only_events_newer_than_a_row_change_the_rows_read_apart_from_the_live_ones() {
        let total = 1_000;
        let mut transcript = opened(total);
        transcript.want(Place::Oldest);
        let mut oldest = answer(&Place::Oldest, total);
        oldest["watermark"]["seq"] = json!(1_050);
        transcript
            .place("ses_a", EPOCH, &Place::Oldest, &oldest)
            .unwrap();
        transcript.anchor = Some(Anchor {
            id: "msg_00020".into(),
            line: 0,
        });
        transcript.event("ses_a", EPOCH, &deleted("msg_00010", 1_050));
        transcript.event(
            "ses_a",
            EPOCH,
            &durable(
                "session.revert.committed",
                1_049,
                json!({"messageID":"msg_00005"}),
            ),
        );
        let mut foreign = deleted("msg_00011", 1_060);
        foreign["sourceEpoch"] = json!("epoch_b");
        transcript.event("ses_a", EPOCH, &foreign);
        assert!(transcript.away());
        assert!(transcript.find("msg_00010").is_some() && transcript.find("msg_00011").is_some());

        let mut newest = answer(&Place::Newest, total);
        newest["watermark"]["seq"] = json!(1_100);
        transcript.latest("ses_a", EPOCH, newest).unwrap();
        transcript.event("ses_a", EPOCH, &deleted("msg_00020", 1_070));
        assert!(
            transcript.find("msg_00020").is_none(),
            "older than the live page but newer than the row"
        );
        assert_eq!(transcript.anchor.as_ref().unwrap().id, "msg_00021");
        transcript.event(
            "ses_a",
            EPOCH,
            &durable(
                "session.revert.committed",
                1_080,
                json!({"messageID":"msg_00005"}),
            ),
        );
        assert!(!transcript.away() && transcript.find("msg_00010").is_none());
    }

    #[test]
    fn a_page_overtaken_by_a_delete_an_edit_or_a_revert_brings_nothing_stale_back() {
        let total = 1_000;
        let at = |place: &Place, seq: u64| {
            let mut value = answer(place, total);
            value["watermark"]["seq"] = json!(seq);
            value
        };
        let edited = |id: &str, seq: u64| {
            durable(
                "session.tool.success",
                seq,
                json!({"assistantMessageID":id,"callID":"call"}),
            )
        };
        let without = |mut value: Value, id: &str| {
            value["messages"]
                .as_array_mut()
                .unwrap()
                .retain(|message| message["id"] != id);
            value
        };

        let mut transcript = opened(total);
        let cursor = transcript.before.clone().unwrap();
        let above = Place::Before(cursor.clone());
        transcript.anchor = Some(Anchor {
            id: first(&transcript),
            line: 0,
        });
        transcript.event("ses_a", EPOCH, &deleted("msg_00850", 1_001));
        assert!(
            transcript
                .older("ses_a", EPOCH, &cursor, at(&above, 1_000))
                .unwrap()
        );
        assert!(transcript.find("msg_00850").is_none() && transcript.find("msg_00849").is_some());

        let cursor = transcript.before.clone().unwrap();
        let above = Place::Before(cursor.clone());
        transcript.event("ses_a", EPOCH, &edited("msg_00750", 1_002));
        assert!(
            !transcript
                .older("ses_a", EPOCH, &cursor, at(&above, 1_001))
                .unwrap()
        );
        assert_eq!(transcript.next_read(), Some(above.clone()));
        assert!(
            transcript
                .older("ses_a", EPOCH, &cursor, at(&above, 1_002))
                .unwrap()
        );
        assert!(transcript.find("msg_00750").is_some());

        for place in [Place::Oldest, Place::Around("msg_00300".into())] {
            transcript.want(place.clone());
            let id = field(&answer(&place, total)["messages"][3], "id")
                .unwrap()
                .to_owned();
            let seq = transcript.through.unwrap();
            transcript.event("ses_a", EPOCH, &deleted(&id, seq + 1));
            assert_eq!(
                transcript
                    .place("ses_a", EPOCH, &place, &at(&place, seq))
                    .unwrap(),
                Placed::Shown
            );
            assert!(transcript.find(&id).is_none());
            transcript.anchor = Some(Anchor {
                id: last(&transcript),
                line: 0,
            });
            let Some(Place::After(cursor)) = transcript.next_read() else {
                panic!("the page below follows");
            };
            let below = Place::After(cursor.clone());
            let next = field(&answer(&below, total)["messages"][1], "id")
                .unwrap()
                .to_owned();
            transcript.event("ses_a", EPOCH, &deleted(&next, seq + 2));
            assert!(
                transcript
                    .newer("ses_a", EPOCH, &cursor, &at(&below, seq + 1))
                    .unwrap()
            );
            assert!(transcript.find(&next).is_none());
        }

        let search = Place::Search {
            text: "message 500".into(),
            from: Box::new(Place::Newest),
        };
        transcript.want(search.clone());
        let around = Place::Around("msg_00500".into());
        let seq = transcript.through.unwrap();
        transcript.event("ses_a", EPOCH, &edited("msg_00500", seq + 1));
        transcript.event(
            "ses_a",
            EPOCH,
            &durable(
                "session.revert.committed",
                seq + 2,
                json!({"messageID":"msg_00900"}),
            ),
        );
        transcript.want(search.clone());
        assert_eq!(
            transcript
                .place("ses_a", EPOCH, &search, &at(&around, seq + 1))
                .unwrap(),
            Placed::Again
        );
        assert_eq!(transcript.next_read(), Some(search.clone()));
        let fresh = without(at(&around, seq + 2), "msg_00501");
        assert_eq!(
            transcript.place("ses_a", EPOCH, &search, &fresh).unwrap(),
            Placed::Shown
        );
        assert!(transcript.find("msg_00500").is_some() && transcript.find("msg_00501").is_none());
    }

    #[test]
    fn a_page_that_is_overtaken_again_and_again_ends_with_an_error() {
        let mut transcript = opened(1_000);
        transcript.want(Place::Oldest);
        let page = answer(&Place::Oldest, 1_000);
        transcript.event(
            "ses_a",
            EPOCH,
            &durable(
                "session.revert.committed",
                1_001,
                json!({"messageID":"msg_00990"}),
            ),
        );
        transcript.want(Place::Oldest);
        for _ in 0..REREADS {
            assert_eq!(
                transcript
                    .place("ses_a", EPOCH, &Place::Oldest, &page)
                    .unwrap(),
                Placed::Again
            );
        }
        assert!(
            transcript
                .place("ses_a", EPOCH, &Place::Oldest, &page)
                .is_err()
        );
        transcript.read_failed();
        assert_eq!(transcript.next_read(), None);
    }

    #[test]
    fn a_cancelled_jump_shows_nothing_and_leaves_the_next_one_waiting() {
        let mut transcript = opened(1_000);
        transcript.want(Place::Oldest);
        transcript.cancel_jump();
        let late = answer(&Place::Oldest, 1_000);
        assert!(!transcript.expects(&Place::Oldest));
        assert_eq!(
            transcript
                .place("ses_a", EPOCH, &Place::Oldest, &late)
                .unwrap(),
            Placed::Ignored
        );
        assert!(!transcript.away());
        let next = Place::Around("msg_00300".into());
        transcript.want(next.clone());
        assert_eq!(
            transcript
                .place("ses_a", EPOCH, &Place::Oldest, &late)
                .unwrap(),
            Placed::Ignored
        );
        assert_eq!(transcript.next_read(), Some(next));
    }

    #[test]
    fn missed_events_make_the_rows_around_the_reader_be_read_again() {
        let mut transcript = opened(1_000);
        transcript.want(Place::Oldest);
        transcript
            .place(
                "ses_a",
                EPOCH,
                &Place::Oldest,
                &answer(&Place::Oldest, 1_000),
            )
            .unwrap();
        transcript.anchor = Some(Anchor {
            id: "msg_00010".into(),
            line: 2,
        });
        transcript.reset_execution_observation();
        transcript
            .latest("ses_a", EPOCH, answer(&Place::Newest, 1_020))
            .unwrap();
        let place = Place::Around("msg_00010".into());
        assert_eq!(transcript.next_read(), Some(place.clone()));
        assert_eq!(
            transcript
                .place("ses_a", EPOCH, &place, &answer(&place, 1_010))
                .unwrap(),
            Placed::Again,
            "a page read before the gap was closed"
        );
        let mut fresh = answer(&place, 1_020);
        fresh["messages"].as_array_mut().unwrap().remove(5);
        assert_eq!(
            transcript.place("ses_a", EPOCH, &place, &fresh).unwrap(),
            Placed::Shown
        );
        assert!(transcript.find("msg_00005").is_none());
        assert_eq!(transcript.anchor.as_ref().unwrap().line, 2);
    }
}
