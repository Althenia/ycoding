use serde_json::Value;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
};

use super::{INVALID_DATA, WorkspaceError, array, field, text};
use ycoding_client::transcript::{FOLLOWING, Limit, READING, near, stored, weight};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Page {
    pub session: String,
    pub epoch: String,
    pub origin: Option<url::Url>,
    pub revert: Option<String>,
    pub watermark: Option<u64>,
    pub before: Option<String>,
    pub messages: Arc<Vec<Value>>,
    /// The last message above rows that are not loaded; the newest rows follow it.
    pub gap: Option<String>,
    pub head: Option<Head>,
    /// Whether the service reads on from any message, not only from its own page cursors.
    pub paged: bool,
    /// The rows above the gap were kept across a break and have to be read again.
    pub unverified: bool,
    /// Messages that arrived shortened because one row would be too large.
    pub large: HashSet<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Head {
    pub token: String,
    pub unchanged: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Coverage {
    origin: url::Url,
    session: String,
    epoch: String,
    watermark: Option<u64>,
    oldest: Option<String>,
    before: Option<String>,
    rows: usize,
}

#[derive(Default)]
pub(crate) struct Windows(VecDeque<Coverage>);

impl Windows {
    pub fn remember(&mut self, page: &Page) {
        let Some(window) = page.coverage() else {
            return;
        };
        self.0
            .retain(|prior| !prior.matches(&window.origin, &window.session, &window.epoch));
        self.0.push_front(window);
        self.0.truncate(64);
    }

    pub fn get(&self, origin: &url::Url, session: &str, epoch: &str) -> Option<Coverage> {
        self.0
            .iter()
            .find(|entry| entry.matches(origin, session, epoch))
            .cloned()
    }
}

impl Coverage {
    pub fn matches(&self, origin: &url::Url, session: &str, epoch: &str) -> bool {
        &self.origin == origin && self.session == session && self.epoch == epoch
    }

    pub fn within_limits(&self) -> bool {
        self.rows <= FOLLOWING.rows
    }

    pub async fn recover<Fut>(
        &self,
        head: &mut Value,
        fetch: impl FnMut(String) -> Fut,
    ) -> Result<(), WorkspaceError>
    where
        Fut: std::future::Future<Output = Result<Value, WorkspaceError>>,
    {
        if head["sourceEpoch"] != self.epoch
            || head["session"]["id"] != self.session
            || head["watermark"]["aggregateID"] != self.session
        {
            return Err(INVALID_DATA);
        }
        check_watermark(self.watermark, head["watermark"]["seq"].as_u64())?;
        let Some(oldest) = self.oldest.as_deref() else {
            return Ok(());
        };
        if head["headUnchanged"] == true {
            return Ok(());
        }
        ycoding_client::transcript::Coverage {
            oldest: oldest.to_owned(),
            before: self.before.clone(),
            older_rows: self.rows,
        }
        .refresh(head, fetch, || INVALID_DATA)
        .await?;
        Ok(())
    }
}

fn check_watermark(current: Option<u64>, next: Option<u64>) -> Result<(), WorkspaceError> {
    if next < current {
        return Err(WorkspaceError::Read(
            "The Session snapshot is older than the resident history. Refresh history.",
        ));
    }
    Ok(())
}

impl Page {
    pub fn parse(value: &Value, session: &str) -> Result<Self, WorkspaceError> {
        if text(field(value, "session")?, "id")? != session
            || text(field(value, "watermark")?, "aggregateID")? != session
        {
            return Err(INVALID_DATA);
        }
        let epoch = text(value, "sourceEpoch")?;
        if epoch.is_empty() {
            return Err(INVALID_DATA);
        }
        let watermark = value["watermark"]
            .get("seq")
            .map(|seq| seq.as_u64().ok_or(INVALID_DATA))
            .transpose()?;
        let before = value
            .get("before")
            .map(|before| {
                before
                    .as_str()
                    .filter(|before| !before.is_empty())
                    .map(str::to_owned)
                    .ok_or(INVALID_DATA)
            })
            .transpose()?;
        let mut messages = Vec::new();
        let mut seen = HashMap::new();
        for message in array(field(value, "messages")?)? {
            let id = text(message, "id")?;
            if let Some(index) = seen.get(id).copied() {
                messages[index] = message.clone();
            } else {
                seen.insert(id.to_owned(), messages.len());
                messages.push(message.clone());
            }
        }
        let unchanged = value["headUnchanged"].as_bool() == Some(true);
        let head = value["headToken"]
            .as_str()
            .filter(|token| !token.is_empty())
            .map(|token| Head {
                token: token.into(),
                unchanged,
            });
        if unchanged && (head.is_none() || before.is_some() || !messages.is_empty()) {
            return Err(INVALID_DATA);
        }
        let mut large: HashSet<_> = value["oversized"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|id| seen.contains_key(*id))
            .map(str::to_owned)
            .collect();
        for message in &mut messages {
            if message["type"] != "assistant" {
                continue;
            }
            let id = text(message, "id")?;
            if message["metadata"]["ycoding.shortened"] == true {
                large.insert(id.to_owned());
            } else if large.contains(id) {
                message["content"] = Value::Array(Vec::new());
                if let Some(metadata) = message.get_mut("metadata").and_then(Value::as_object_mut) {
                    metadata.remove("ycoding.live");
                }
            }
        }
        Ok(Self {
            session: session.into(),
            epoch: epoch.into(),
            origin: None,
            revert: value["session"]
                .get("revert")
                .map(|revert| text(revert, "messageID").map(str::to_owned))
                .transpose()?,
            watermark,
            before,
            messages: Arc::new(messages),
            gap: None,
            head,
            paged: false,
            unverified: false,
            large,
        })
    }

    pub fn holds(&self, id: &str) -> bool {
        self.index(id).is_some()
    }

    pub fn keeps_part(&self, previous: &Self, message: &str) -> bool {
        self.session == previous.session
            && self.origin == previous.origin
            && self.epoch == previous.epoch
            && self.revert == previous.revert
            && self.large.contains(message)
            && self
                .index(message)
                .zip(previous.index(message))
                .is_some_and(|(new, old)| self.messages[new] == previous.messages[old])
    }

    /// The messages above the gap.
    pub fn above_gap(&self) -> HashSet<&str> {
        self.messages[..self.live()]
            .iter()
            .filter_map(|message| message["id"].as_str())
            .collect()
    }

    pub fn first(&self) -> Option<&str> {
        self.messages.first()?["id"].as_str()
    }

    pub fn follows_within_limits(&self) -> bool {
        self.gap.is_none() && fits(&self.messages, FOLLOWING)
    }

    fn index(&self, id: &str) -> Option<usize> {
        self.messages.iter().position(|message| message["id"] == id)
    }

    /// Where the newest rows start.
    fn live(&self) -> usize {
        self.gap
            .as_deref()
            .and_then(|id| self.index(id))
            .map_or(0, |index| index + 1)
    }

    /// Keeps the rows around `reader` and the newest ones. Without a reader only the newest stay.
    pub fn bound(&mut self, reader: Option<&str>) {
        let live = self.live();
        let reader = reader.and_then(|id| self.index(id));
        if self.messages.len() == live {
            return;
        }
        if !self.paged {
            self.bound_by_cursor(live, reader);
            return;
        }
        let newest = near(
            &self.messages[live..],
            self.messages.len() - live - 1,
            FOLLOWING,
        )
        .start
            + live;
        let run = match reader {
            Some(index) if index < live => 0..live,
            _ => live..self.messages.len(),
        };
        let kept = reader.map(|index| {
            let kept = near(&self.messages[run.clone()], index - run.start, READING);
            kept.start + run.start..kept.end + run.start
        });
        let (start, hole) = match kept {
            Some(kept) if kept.end < newest || kept.end <= live => {
                (kept.start, Some(kept.end..newest))
            }
            Some(kept) => (kept.start, None),
            None => (newest, None),
        };
        if start == 0 && hole.as_ref().is_some_and(|hole| hole.is_empty()) {
            return;
        }
        if start == 0 && hole.is_none() && self.gap.is_none() {
            return;
        }
        let messages = Arc::make_mut(&mut self.messages);
        self.gap = hole.and_then(|hole| {
            let gap = messages[hole.start - 1]["id"].as_str().map(str::to_owned);
            messages.drain(hole);
            gap
        });
        if start > 0 {
            messages.drain(..start);
            self.before = messages
                .iter()
                .find(|message| stored(message))
                .and_then(|message| message["id"].as_str())
                .map(str::to_owned);
        }
        self.unverified &= self.gap.is_some();
        self.forget_large();
    }

    /// An older service only reads on from the oldest row, so the rows below the reader leave.
    fn bound_by_cursor(&mut self, live: usize, reader: Option<usize>) {
        let Some(reader) = reader else {
            return;
        };
        let run = if reader < live {
            live
        } else {
            self.messages.len()
        };
        if fits(&self.messages[..run], READING) {
            return;
        }
        let kept = near(&self.messages[..run], 0, READING).end;
        if kept <= reader {
            return;
        }
        let newest = near(
            &self.messages[live..],
            self.messages.len() - live - 1,
            FOLLOWING,
        )
        .start
            + live;
        if kept >= newest {
            return;
        }
        self.gap = self.messages[kept - 1]["id"].as_str().map(str::to_owned);
        Arc::make_mut(&mut self.messages).drain(kept..newest);
        self.forget_large();
    }

    fn forget_large(&mut self) {
        let resident: HashSet<_> = self
            .messages
            .iter()
            .filter_map(|message| message["id"].as_str())
            .collect();
        self.large.retain(|id| resident.contains(id.as_str()));
    }

    fn inherit_large(&mut self, source: &Self, rows: &[Value]) {
        self.large.extend(
            rows.iter()
                .filter_map(|row| source.large.get(row["id"].as_str()?).cloned()),
        );
    }

    /// Shows the page read at another place in the history, above the newest rows.
    pub fn place(&self, mut page: Self) -> Result<Self, WorkspaceError> {
        if self.session != page.session
            || self.epoch != page.epoch
            || self.origin != page.origin
            || (self.origin.is_some() && page.watermark < self.watermark)
            || page.is_unchanged()
            || page.messages.is_empty()
        {
            return Err(WorkspaceError::Read(
                "This place in the history could not be read. Refresh history.",
            ));
        }
        let live = &self.messages[self.live()..];
        let meets = page
            .messages
            .iter()
            .position(|message| live.iter().any(|row| row["id"] == message["id"]));
        let kept = match meets {
            Some(at) => {
                let id = page.messages[at]["id"].clone();
                Arc::make_mut(&mut page.messages).truncate(at);
                let from = live.iter().position(|row| row["id"] == id).unwrap_or(0);
                &live[from..]
            }
            None => live,
        };
        page.gap = page
            .messages
            .last()
            .filter(|_| meets.is_none())
            .and_then(|message| message["id"].as_str())
            .map(str::to_owned);
        page.forget_large();
        page.inherit_large(self, kept);
        Arc::make_mut(&mut page.messages).extend(kept.iter().cloned());
        page.head = (page.watermark == self.watermark && page.revert == self.revert)
            .then(|| self.head.clone())
            .flatten();
        page.watermark = self.watermark;
        page.paged = self.paged;
        Ok(page)
    }

    /// Adds the page below the gap and closes it once that page reaches the newest rows.
    pub fn newer(&self, newer: Self) -> Result<Self, WorkspaceError> {
        if self.session != newer.session
            || self.epoch != newer.epoch
            || self.origin != newer.origin
            || self.revert != newer.revert
            || (self.origin.is_some() && newer.watermark < self.watermark)
            || self.gap.is_none()
            || newer.is_unchanged()
        {
            return Err(WorkspaceError::Read(
                "The next history page does not belong to the resident Session. Refresh history.",
            ));
        }
        let live = self.live();
        let resident: HashSet<_> = self
            .messages
            .iter()
            .filter_map(|message| message["id"].as_str())
            .collect();
        let meets = newer.messages.iter().any(|message| {
            self.messages[live..]
                .iter()
                .any(|row| row["id"] == message["id"])
        });
        let added: Vec<_> = newer
            .messages
            .iter()
            .filter(|message| {
                message["id"]
                    .as_str()
                    .is_some_and(|id| !resident.contains(id))
            })
            .cloned()
            .collect();
        let last = added
            .iter()
            .rfind(|message| stored(message))
            .and_then(|message| message["id"].as_str())
            .map(str::to_owned);
        if last.is_none() && !meets {
            return Err(WorkspaceError::Read(
                "The next history page did not advance. Refresh history.",
            ));
        }
        let mut next = self.clone();
        next.inherit_large(&newer, &added);
        Arc::make_mut(&mut next.messages).splice(live..live, added);
        next.gap = if meets { None } else { last };
        Ok(next)
    }

    pub fn coverage(&self) -> Option<Coverage> {
        Some(Coverage {
            origin: self.origin.clone()?,
            session: self.session.clone(),
            epoch: self.epoch.clone(),
            watermark: self.watermark,
            oldest: self
                .messages
                .get(self.live())
                .and_then(|row| row["id"].as_str())
                .map(str::to_owned),
            before: self.before.clone().filter(|_| self.gap.is_none()),
            rows: self.messages.len() - self.live(),
        })
    }

    pub fn matches_source(&self, session: &str, source: Option<(&url::Url, &str)>) -> bool {
        self.session == session
            && self.origin.as_ref() == source.map(|(origin, _)| origin)
            && source.is_none_or(|(_, epoch)| self.epoch == epoch)
    }

    pub fn known_head(&self, session: &str, origin: &url::Url, epoch: &str) -> Option<&str> {
        let head = self.head.as_ref()?;
        (self.matches_source(session, Some((origin, epoch))) && !head.unchanged)
            .then_some(head.token.as_str())
    }

    pub fn is_unchanged(&self) -> bool {
        self.head.as_ref().is_some_and(|head| head.unchanged)
    }

    pub fn accepts_head(&self, next: &Self) -> bool {
        next.head.as_ref().is_some_and(|head| {
            head.unchanged
                && next.watermark >= self.watermark
                && self.revert == next.revert
                && next.origin.as_ref().is_some_and(|origin| {
                    self.known_head(&next.session, origin, &next.epoch) == Some(head.token.as_str())
                })
        })
    }

    pub fn apply_head(&mut self, next: &Self) -> Result<(), WorkspaceError> {
        if !self.accepts_head(next) {
            return Err(INVALID_DATA);
        }
        self.watermark = next.watermark;
        Ok(())
    }

    /// Puts the newest rows below the resident ones that `reader` still needs.
    pub fn refresh(
        current: Option<&Self>,
        mut next: Self,
        reader: Option<&str>,
    ) -> Result<Self, WorkspaceError> {
        if next.is_unchanged() {
            return Err(INVALID_DATA);
        }
        if let Some(current) = current.filter(|current| {
            current.session == next.session
                && current.epoch == next.epoch
                && current.origin == next.origin
        }) {
            check_watermark(current.watermark, next.watermark)?;
            if current.origin.is_some() && current.revert == next.revert {
                next.keep_above(current, reader);
                return Ok(next);
            }
            if next.origin.is_none()
                && next.before.is_some()
                && current.revert == next.revert
                && let Some(first) = next.messages.first()
                && let Some(index) = current
                    .messages
                    .iter()
                    .position(|message| message["id"] == first["id"])
                && index > 0
                && next.messages.len() >= current.messages.len() - index
                && current.messages[index..]
                    .iter()
                    .zip(next.messages.iter())
                    .all(|(left, right)| left["id"] == right["id"])
            {
                let ids: HashSet<_> = next
                    .messages
                    .iter()
                    .filter_map(|message| message["id"].as_str())
                    .collect();
                let mut prefix: Vec<_> = current.messages[..index]
                    .iter()
                    .filter(|message| message["id"].as_str().is_some_and(|id| !ids.contains(id)))
                    .cloned()
                    .collect();
                next.inherit_large(current, &prefix);
                prefix.append(Arc::make_mut(&mut next.messages));
                next.messages = Arc::new(prefix);
                next.before = current.before.clone();
            }
        }
        Ok(next)
    }

    fn keep_above(&mut self, current: &Self, reader: Option<&str>) {
        let live = current.live();
        let reader = reader.and_then(|id| current.index(id));
        let meets = self
            .messages
            .iter()
            .filter(|_| current.paged)
            .enumerate()
            .find_map(|(at, message)| {
                let index = current.messages[live..]
                    .iter()
                    .position(|row| row["id"] == message["id"])?;
                Some((at, index + live))
            });
        let upper = reader.is_some_and(|index| index < live);
        let (kept, gap) = match (meets, reader) {
            (Some((0, index)), _) if upper || current.gap.is_none() => {
                (0..index, current.gap.clone())
            }
            (Some((0, index)), _) => (live..index, None),
            (_, Some(_)) if upper => (0..live, current.gap.clone()),
            (None, Some(_)) if current.paged && self.before.is_some() => {
                let run = live..current.messages.len();
                let end = current.messages[run.clone()]
                    .iter()
                    .rposition(stored)
                    .map(|index| run.start + index + 1);
                let Some(end) = end else {
                    return;
                };
                self.unverified = true;
                (
                    run.start..end,
                    current.messages[end - 1]["id"].as_str().map(str::to_owned),
                )
            }
            _ => return,
        };
        if kept.is_empty() {
            return;
        }
        self.before = if kept.start == 0 {
            current.before.clone()
        } else {
            current.messages[kept.clone()]
                .iter()
                .find(|message| stored(message))
                .and_then(|message| message["id"].as_str())
                .map(str::to_owned)
        };
        self.gap = gap;
        self.inherit_large(current, &current.messages[kept.clone()]);
        let mut messages = current.messages[kept].to_vec();
        messages.append(Arc::make_mut(&mut self.messages));
        self.messages = Arc::new(messages);
    }

    pub fn older(&self, mut older: Self) -> Result<Self, WorkspaceError> {
        if self.session != older.session
            || self.epoch != older.epoch
            || self.origin != older.origin
            || self.revert != older.revert
            || (self.origin.is_some() && older.watermark < self.watermark)
            || self.before.is_none()
            || older.is_unchanged()
        {
            return Err(WorkspaceError::Read(
                "The older history page does not belong to the resident Session. Refresh history.",
            ));
        }
        if older.before.is_some() && older.before == self.before {
            return Err(WorkspaceError::Read(
                "The older history cursor did not advance. Refresh history.",
            ));
        }
        let current: HashMap<_, _> = self
            .messages
            .iter()
            .filter_map(|message| message["id"].as_str().map(|id| (id, message)))
            .collect();
        for message in Arc::make_mut(&mut older.messages) {
            if let Some(found) = message["id"].as_str().and_then(|id| current.get(id)) {
                *message = (*found).clone();
            }
        }
        let ids: HashSet<_> = older
            .messages
            .iter()
            .filter_map(|message| message["id"].as_str().map(str::to_owned))
            .collect();
        Arc::make_mut(&mut older.messages).extend(
            self.messages
                .iter()
                .filter(|message| message["id"].as_str().is_some_and(|id| !ids.contains(id)))
                .cloned(),
        );
        older.gap = self.gap.clone();
        older.paged = self.paged;
        older.unverified = self.unverified;
        older.large.retain(|id| !current.contains_key(id.as_str()));
        older.large.extend(self.large.iter().cloned());
        older.head = (older.watermark == self.watermark)
            .then(|| self.head.clone())
            .flatten();
        older.watermark = self.watermark;
        Ok(older)
    }
}

fn fits(messages: &[Value], limit: Limit) -> bool {
    messages.len() <= limit.rows && messages.iter().map(weight).sum::<usize>() <= limit.bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn page(ids: &[&str], before: Option<&str>, watermark: u64) -> Page {
        Page {
            session: "session".into(),
            epoch: "epoch".into(),
            watermark: Some(watermark),
            before: before.map(str::to_owned),
            messages: Arc::new(
                ids.iter()
                    .map(|id| json!({"id":id,"type":"user","text":id}))
                    .collect(),
            ),
            gap: None,
            head: None,
            origin: None,
            revert: None,
            paged: true,
            unverified: false,
            large: HashSet::new(),
        }
    }

    #[test]
    fn older_and_refresh_keep_resident_history_and_reject_stale_pages() {
        let current = page(&["m3", "m4"], Some("c3"), 10);
        let loaded = current
            .older(page(&["m1", "m2", "m3"], Some("c1"), 4))
            .unwrap();
        let refreshed = Page::refresh(
            Some(&loaded),
            page(&["m3", "m4", "m5"], Some("c3b"), 12),
            None,
        )
        .unwrap();
        assert_eq!(
            refreshed
                .messages
                .iter()
                .map(|message| message["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["m1", "m2", "m3", "m4", "m5"]
        );
        assert_eq!(refreshed.before.as_deref(), Some("c1"));
        assert!(Page::refresh(Some(&loaded), page(&["m3"], None, 9), None).is_err());
        assert!(current.older(page(&["m1"], Some("c3"), 4)).is_err());
        let mut foreign = page(&["m1"], None, 4);
        foreign.epoch = "other".into();
        assert!(current.older(foreign).is_err());
    }

    fn long(range: std::ops::Range<usize>, before: Option<&str>) -> Page {
        let ids: Vec<_> = range.map(|index| format!("msg_{index:05}")).collect();
        page(
            &ids.iter().map(String::as_str).collect::<Vec<_>>(),
            before,
            10,
        )
    }

    #[test]
    fn reading_far_up_and_down_shows_every_message_within_the_row_limits() {
        let total = 2_000;
        let mut shown = long(total - 100..total, Some("msg_01900"));
        let mut seen = HashSet::new();
        let mut first = total - 100;
        while first > 0 {
            let reader = shown.messages[0]["id"].as_str().unwrap().to_owned();
            assert_eq!(shown.before.as_deref(), Some(reader.as_str()));
            let from = first.saturating_sub(100);
            let before = (from > 0).then(|| format!("msg_{from:05}"));
            shown = shown.older(long(from..first, before.as_deref())).unwrap();
            shown.bound(Some(&reader));
            first = shown.messages[0]["id"].as_str().unwrap()[4..]
                .parse()
                .unwrap();
            seen.extend(shown.messages.iter().map(|row| row["id"].to_string()));
            assert!(shown.messages.len() <= READING.rows + FOLLOWING.rows);
            assert_eq!(shown.messages.last().unwrap()["id"], "msg_01999");
        }
        assert_eq!(seen.len(), total);
        seen.clear();
        while let Some(gap) = shown.gap.clone() {
            seen.extend(shown.messages.iter().map(|row| row["id"].to_string()));
            let from: usize = gap[4..].parse::<usize>().unwrap() + 1;
            shown = shown
                .newer(long(from..(from + 100).min(total), None))
                .unwrap();
            shown.bound(Some(&gap));
            assert!(shown.index(&gap).is_some());
            assert!(shown.messages.len() <= READING.rows + FOLLOWING.rows);
        }
        seen.extend(shown.messages.iter().map(|row| row["id"].to_string()));
        assert_eq!(seen.len(), total);
        shown.bound(None);
        assert!(shown.messages.len() <= FOLLOWING.rows);
        assert_eq!(shown.before.as_deref(), shown.messages[0]["id"].as_str());
    }

    #[test]
    fn a_notice_at_the_end_of_the_next_page_keeps_the_gap_ahead_of_the_reader() {
        let newest = long(10..12, Some("msg_00010"));
        let mut shown = newest.place(long(0..1, None)).unwrap();
        for (index, kind) in ["skill", "agent-switched", "model-switched", "compaction"]
            .into_iter()
            .enumerate()
        {
            let end = 2 * (index + 1);
            let mut next = long(end - 1..end + 1, None);
            Arc::make_mut(&mut next.messages)[1]["type"] = json!(kind);
            shown = shown.newer(next).unwrap();
            assert_eq!(shown.gap, Some(format!("msg_{end:05}")));
            assert_eq!(shown.above_gap().len(), end + 1);
        }
        shown = shown.newer(long(9..12, None)).unwrap();
        assert!(shown.gap.is_none());
        assert_eq!(shown.messages.len(), 12);
        for (index, message) in shown.messages.iter().enumerate() {
            assert_eq!(message["id"], format!("msg_{index:05}"));
        }
    }

    #[test]
    fn large_rows_leave_by_size_and_following_drops_the_rows_above_the_gap() {
        let mut large = long(0..60, Some("older"));
        for message in Arc::make_mut(&mut large.messages) {
            message["text"] = json!("x".repeat(1024 * 1024));
        }
        large.bound(Some("msg_00010"));
        assert!(large.gap.is_some() && large.index("msg_00010").is_some());
        let bytes: usize = large
            .messages
            .iter()
            .map(ycoding_client::transcript::weight)
            .sum();
        assert!(bytes <= READING.bytes + FOLLOWING.bytes);
        large.bound(None);
        assert!(large.gap.is_none() && large.index("msg_00010").is_none());
        assert_eq!(large.messages.last().unwrap()["id"], "msg_00059");
    }

    #[test]
    fn recovered_coverage_does_not_merge_a_stale_prefix() {
        let current = page(&["m3", "m4"], Some("c3"), 10);
        let mut loaded = current
            .older(page(&["removed", "m2"], Some("c1"), 10))
            .unwrap();
        loaded.paged = false;
        loaded.origin = Some(url::Url::parse("https://example.test").unwrap());
        assert_eq!(
            loaded.coverage().unwrap().oldest.as_deref(),
            Some("removed")
        );
        let mut recovered = page(&["m2", "m3", "m4"], Some("c1"), 11);
        recovered.paged = false;
        recovered.origin.clone_from(&loaded.origin);
        Arc::make_mut(&mut recovered.messages)[0]["text"] = json!("new content");
        let refreshed = Page::refresh(Some(&loaded), recovered, None).unwrap();
        assert_eq!(refreshed.messages.len(), 3);
        assert_eq!(refreshed.messages[0]["text"], "new content");
        assert_eq!(refreshed.coverage().unwrap().oldest.as_deref(), Some("m2"));
    }

    fn snapshot(messages: Value, before: &str) -> Value {
        json!({"session":{"id":"session"},"sourceEpoch":"epoch","watermark":{"aggregateID":"session","seq":11},"before":before,"messages":messages})
    }

    #[compio::test]
    async fn shrinking_tool_windows_revalidate_all_loaded_pages_past_a_checkpoint() {
        let tools = |range: std::ops::Range<usize>| {
            range.map(|i| json!({
            "id":format!("m{i}"), "type":"assistant",
            "content":[{"id":format!("tool{i}"),"type":"tool","state":{"status":"completed"}}]
        })).collect::<Vec<_>>()
        };
        let mut resident = page(&["prompt"], Some("c0"), 10);
        Arc::make_mut(&mut resident.messages).extend(tools(0..3));
        resident.origin = Some(url::Url::parse("https://example.test").unwrap());
        let mut head = snapshot(json!(tools(201..202)), "c201");
        let mut pages = [
            ("c201", snapshot(json!(tools(101..201)), "c101")),
            ("c101", snapshot(json!(tools(1..101)), "c1")),
            ("c1", snapshot(json!([
                {"id":"summary","type":"compaction","status":"completed","reason":"auto","summary":"Earlier work"},
                {"id":"checkpoint","type":"synthetic","metadata":{"compactionCheckpoint":{"through":7}}},
                tools(0..1)[0]
            ]), "c0b")),
            ("c0b", snapshot(json!([{"id":"prompt","type":"user"}]), "c0")),
        ].into_iter();
        resident
            .coverage()
            .unwrap()
            .recover(&mut head, |cursor| {
                let (expected, reply) = pages.next().expect("Read past the loaded history");
                assert_eq!(cursor, expected);
                std::future::ready(Ok(reply))
            })
            .await
            .unwrap();
        assert!(pages.next().is_none());
        let active = Page::refresh(None, Page::parse(&head, "session").unwrap(), None).unwrap();
        assert_eq!(active.messages.len(), 205);
        assert_eq!(active.messages[0]["id"], "prompt");
        assert_eq!(active.messages[204]["id"], "m201");
        assert_eq!(active.before.as_deref(), Some("c0"));
    }

    #[compio::test]
    async fn recovery_rejects_foreign_stale_reverted_and_repeated_cursor_pages() {
        let mut resident = page(&["prompt", "m1"], None, 10);
        resident.origin = Some(url::Url::parse("https://example.test").unwrap());
        let coverage = resident.coverage().unwrap();
        let mut stale = snapshot(json!([{"id":"m2"}]), "c2");
        stale["watermark"]["seq"] = json!(9);
        assert!(
            coverage
                .recover(&mut stale, async |_| panic!("stale head requested history"))
                .await
                .is_err()
        );
        for (field, value) in [
            ("sourceEpoch", json!("elsewhere")),
            ("session", json!({"id":"other"})),
            (
                "session",
                json!({"id":"session","revert":{"messageID":"m1"}}),
            ),
            ("watermark", json!({"aggregateID":"session","seq":10})),
            ("watermark", json!({"aggregateID":"other","seq":11})),
            ("before", json!("c2")),
            ("headUnchanged", json!(true)),
            ("messages", json!([{"id":"m2"}])),
            ("messages", json!([])),
        ] {
            let mut head = snapshot(json!([{"id":"m2"}]), "c2");
            let mut older = snapshot(json!([{"id":"prompt"},{"id":"m1"}]), "c1");
            older[field] = value;
            let result = coverage
                .recover(&mut head, async |cursor| {
                    assert_eq!(cursor, "c2");
                    Ok(older.clone())
                })
                .await;
            assert!(result.is_err(), "accepted invalid {field}");
        }
        let mut older = resident.clone();
        resident.before = Some("c1".into());
        older.revert = Some("m1".into());
        assert!(resident.older(older).is_err());
    }

    #[compio::test]
    async fn compaction_replay_keeps_every_loaded_row_and_older_access() {
        let mut resident = page(&["prompt", "m1"], Some("c1"), 10);
        resident.origin = Some(url::Url::parse("https://example.test").unwrap());
        for status in ["pending", "running", "failed", "completed", "completed"] {
            let mut head = snapshot(
                json!([
                    {"id":"cmp","type":"compaction","status":status,"jobID":"cmp_1","boundary":{"messageID":"old"}},
                    {"id":"m2","type":"assistant"}
                ]),
                "c2",
            );
            resident
                .coverage()
                .unwrap()
                .recover(&mut head, async |cursor| {
                    assert_eq!(cursor, "c2");
                    Ok(snapshot(
                        json!([{"id":"prompt","type":"user"}, {"id":"m1","type":"assistant"}]),
                        "c1",
                    ))
                })
                .await
                .unwrap();
            let mut next = Page::parse(&head, "session").unwrap();
            next.origin.clone_from(&resident.origin);
            resident = Page::refresh(Some(&resident), next, None).unwrap();
            assert_eq!(resident.messages.len(), 4);
            assert_eq!(resident.messages[0]["id"], "prompt");
            assert_eq!(resident.before.as_deref(), Some("c1"));
        }
        let mut previous = page(&["covered", "old", "retained"], Some("earlier"), 11);
        previous.origin.clone_from(&resident.origin);
        let active = resident.older(previous).unwrap();
        assert_eq!(
            active
                .messages
                .iter()
                .map(|message| message["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["covered", "old", "retained", "prompt", "m1", "cmp", "m2"]
        );
        assert_eq!(active.before.as_deref(), Some("earlier"));
    }

    #[test]
    fn session_window_claims_are_bounded_and_source_scoped() {
        let origin = url::Url::parse("https://example.test").unwrap();
        let mut resident = page(&["prompt"], None, 10);
        resident.origin = Some(origin.clone());
        let mut windows = Windows::default();
        windows.remember(&resident);
        assert_eq!(
            windows.get(&origin, "session", "epoch"),
            resident.coverage()
        );
        assert!(windows.get(&origin, "session", "other").is_none());
        assert!(windows.get(&origin, "other", "epoch").is_none());
        assert!(
            windows
                .get(
                    &url::Url::parse("https://other.test").unwrap(),
                    "session",
                    "epoch"
                )
                .is_none()
        );
        for i in 0..64 {
            resident.session = format!("other-{i}");
            windows.remember(&resident);
        }
        assert!(windows.get(&origin, "session", "epoch").is_none());
        assert_eq!(
            windows.get(&origin, "other-63", "epoch"),
            resident.coverage()
        );
    }

    #[test]
    fn duplicate_messages_keep_the_resident_version_and_a_compaction_removes_nothing() {
        let current = page(&["m3", "m4"], Some("c3"), 10);
        let mut prior = page(&["m1", "m3"], Some("c1"), 4);
        Arc::make_mut(&mut prior.messages)[1]["text"] = json!("stale");
        let loaded = current.older(prior).unwrap();
        assert_eq!(loaded.messages[1]["text"], "m3");
        assert_eq!(loaded.watermark, Some(10));
        let mut next = page(&["m3", "m4", "m5"], Some("ignored"), 12);
        Arc::make_mut(&mut next.messages).insert(2, json!({"id":"cmp","type":"compaction","status":"completed","boundary":{"messageID":"m3"}}));
        let compacted = Page::refresh(Some(&loaded), next, None).unwrap();
        assert_eq!(
            compacted
                .messages
                .iter()
                .map(|message| message["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["m1", "m3", "m4", "cmp", "m5"]
        );
        assert_eq!(compacted.before.as_deref(), Some("c1"));
        let oldest = compacted.older(page(&["m0"], None, 1)).unwrap();
        assert_eq!(oldest.messages.len(), 6);
        assert!(oldest.before.is_none());
    }
}
