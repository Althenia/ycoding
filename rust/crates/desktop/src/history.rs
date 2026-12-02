use crate::ui::Message;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Page {
    pub epoch: String,
    pub watermark: Option<u64>,
    pub before: Option<String>,
    pub messages: Vec<Message>,
    pub checkpoint: bool,
    pub boundary: Option<String>,
}

impl Page {
    fn settle(&mut self) {
        if let Some(boundary) = self.boundary.take()
            && let Some(at) = self.messages.iter().position(|row| row.id == boundary)
        {
            self.messages.drain(..=at);
        }
        if self.checkpoint {
            self.before = None;
        }
    }
}

#[derive(Debug)]
pub(crate) struct Request {
    pub session: String,
    pub revision: u64,
    pub generation: u64,
    pub cursor: String,
    pub epoch: String,
    pub serial: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct History {
    pub session: String,
    pub revision: u64,
    pub generation: u64,
    pub page: Page,
    pub loading: bool,
    pub error: Option<String>,
    pub prepends: u64,
}

impl History {
    pub fn new(session: &str, revision: u64, generation: u64, mut page: Page) -> Self {
        page.settle();
        Self {
            session: session.into(),
            revision,
            generation,
            page,
            loading: false,
            error: None,
            prepends: 0,
        }
    }

    pub fn matches(&self, session: &str, revision: u64, generation: u64) -> bool {
        self.session == session && self.revision == revision && self.generation == generation
    }

    pub fn current(state: &crate::ui::State) -> Option<&Self> {
        let history = state.chat.older_history.as_ref()?;
        let session = state.chat.selected_session.as_deref()?;
        history
            .matches(
                session,
                state.connection.revision()?,
                state.connection.generation,
            )
            .then_some(history)
    }

    pub fn refresh(&mut self, mut next: Page) {
        if next.epoch == self.page.epoch && next.watermark < self.page.watermark {
            return;
        }
        let overlap = next.messages.first().and_then(|first| {
            self.page
                .messages
                .iter()
                .position(|prior| prior.id == first.id)
        });
        if !next.checkpoint
            && next.epoch == self.page.epoch
            && next.before.is_some()
            && let Some(overlap) = overlap.filter(|overlap| *overlap > 0)
        {
            next.before.clone_from(&self.page.before);
            let ids: std::collections::HashSet<_> =
                next.messages.iter().map(|row| row.id.as_str()).collect();
            let prefix = self.page.messages[..overlap]
                .iter()
                .filter(|row| !ids.contains(row.id.as_str()))
                .cloned()
                .collect::<Vec<_>>();
            next.messages.splice(..0, prefix);
        } else if next.epoch != self.page.epoch
            || next.before != self.page.before
            || next.checkpoint
        {
            self.loading = false;
            self.error = None;
        }
        next.settle();
        self.page = next;
    }

    pub fn start(&mut self) -> Option<String> {
        if self.loading {
            return None;
        }
        let cursor = self.page.before.clone()?;
        self.loading = true;
        self.error = None;
        Some(cursor)
    }

    pub fn finish(&mut self, epoch: &str, cursor: &str, outcome: Result<Page, String>) {
        if !self.loading || self.page.epoch != epoch || self.page.before.as_deref() != Some(cursor)
        {
            return;
        }
        self.loading = false;
        match outcome {
            Ok(mut older) if older.epoch == self.page.epoch => {
                let existing: std::collections::HashSet<_> = self
                    .page
                    .messages
                    .iter()
                    .map(|row| row.id.as_str())
                    .collect();
                older
                    .messages
                    .retain(|message| !existing.contains(message.id.as_str()));
                self.page.messages.splice(..0, older.messages);
                self.page.before = older.before;
                self.page.checkpoint |= older.checkpoint;
                self.page.boundary = older.boundary;
                self.page.settle();
                self.prepends = self.prepends.wrapping_add(1);
            }
            Ok(_) => {
                self.error = Some(
                    "The history source changed. Refresh the transcript before retrying.".into(),
                )
            }
            Err(error) => self.error = Some(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(ids: &[&str], cursor: Option<&str>, watermark: u64) -> Page {
        Page {
            epoch: "epoch-a".into(),
            watermark: Some(watermark),
            before: cursor.map(str::to_owned),
            messages: ids
                .iter()
                .map(|id| Message {
                    id: (*id).into(),
                    author: "You".into(),
                    text: (*id).into(),
                    created: 1,
                    from_user: true,
                    streaming: false,
                    parts: Vec::new(),
                })
                .collect(),
            checkpoint: false,
            boundary: None,
        }
    }

    fn ids(history: &History) -> Vec<&str> {
        history
            .page
            .messages
            .iter()
            .map(|row| row.id.as_str())
            .collect()
    }

    #[test]
    fn older_pages_deduplicate_and_live_tail_refresh_keeps_loaded_prefix() {
        let mut history = History::new("ses_a", 3, 2, page(&["m3", "m4", "m5"], Some("c3"), 10));
        assert_eq!(history.start().as_deref(), Some("c3"));
        assert!(history.start().is_none());
        history.finish(
            "epoch-a",
            "c3",
            Ok(page(&["m1", "m2", "m3"], Some("c1"), 4)),
        );
        history.refresh(page(&["m3", "m4", "m5", "m6"], Some("new-c3"), 12));
        assert_eq!(ids(&history), ["m1", "m2", "m3", "m4", "m5", "m6"]);
        assert_eq!(history.page.before.as_deref(), Some("c1"));
        assert_eq!(history.prepends, 1);
        history.refresh(page(&["stale"], Some("stale"), 11));
        assert_eq!(ids(&history), ["m1", "m2", "m3", "m4", "m5", "m6"]);
    }

    #[test]
    fn failed_pages_leave_rows_and_cursor_retryable_and_epoch_change_fences_settlement() {
        let mut history = History::new("ses_a", 3, 2, page(&["m3"], Some("cursor"), 8));
        assert!(history.start().is_some());
        history.finish("epoch-a", "cursor", Err("fixture failure".into()));
        assert_eq!(history.error.as_deref(), Some("fixture failure"));
        assert_eq!(ids(&history), ["m3"]);
        assert!(history.start().is_some());
        let mut other = page(&["other"], Some("new"), 1);
        other.epoch = "epoch-b".into();
        history.refresh(other);
        history.finish("epoch-a", "cursor", Ok(page(&["late"], None, 8)));
        assert_eq!(ids(&history), ["other"]);
        assert!(!history.loading);
        assert!(!history.matches("ses_a", 3, 1));
    }

    #[test]
    fn checkpoint_stops_paging_and_discards_pruned_rows() {
        let mut history = History::new("ses_a", 3, 2, page(&["m4"], Some("old"), 8));
        assert!(history.start().is_some());
        let mut older = page(&["m1", "m2", "m3"], Some("pruned"), 6);
        older.checkpoint = true;
        older.boundary = Some("m2".into());
        history.finish("epoch-a", "old", Ok(older));
        assert_eq!(ids(&history), ["m3", "m4"]);
        assert!(history.start().is_none());
    }
}
