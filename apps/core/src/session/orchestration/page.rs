use super::{
    service::{Error, Service},
    view::task_from_row,
};
use crate::session::{cow_btree::CowBTreeMap, index::SessionEntry, review_fold};
use std::{ops::Bound, sync::Arc};
use ycoding_schema::{
    DomainEncode, LosslessString,
    schema::NonNegativeInt,
    session,
    session_orchestration::{Direction, ListAnchor, ListRank, State, Summary, Task},
};
use ycoding_store::Error as StoreError;

const PAGE_SIZE: usize = 10;
const PINNED_RANK: u8 = 5;

type OrderKey = (u8, i64, i64, String);

#[derive(Clone, Debug, PartialEq)]
pub struct Listing {
    pub data: Vec<Task>,
    pub summary: Summary,
    pub previous: Option<ListAnchor>,
    pub next: Option<ListAnchor>,
}

impl Service {
    pub fn page(
        &self,
        parent_id: &session::Id,
        limit: Option<usize>,
        cursor: Option<&ListAnchor>,
    ) -> Result<Listing, Error> {
        let snapshot = self.sessions.index_snapshot()?;
        if snapshot.get(parent_id.as_lossless()).is_none() {
            return Err(Error::SessionNotFound(parent_id.clone()));
        }
        let empty = Children::default();
        snapshot
            .tasks
            .by_parent
            .get(parent_id.as_lossless())
            .unwrap_or(&empty)
            .page(limit, cursor)
            .map_err(Into::into)
    }

    pub async fn page_staged_async(
        &self,
        parent_id: &session::Id,
        limit: Option<usize>,
        cursor: Option<&ListAnchor>,
    ) -> Result<Listing, Error> {
        self.page(parent_id, limit, cursor)
    }
}

#[derive(Clone, Default)]
pub(in crate::session) struct TaskIndex {
    fingerprints: CowBTreeMap<LosslessString, LosslessString>,
    by_id: CowBTreeMap<LosslessString, IndexedTask>,
    by_parent: CowBTreeMap<LosslessString, Children>,
}

#[derive(Clone)]
struct IndexedTask {
    task: Arc<Task>,
    listed: bool,
}

#[derive(Clone, Default)]
struct Children {
    entries: CowBTreeMap<OrderKey, Arc<Task>>,
    active: i64,
    running: i64,
    waiting: i64,
    paused: i64,
    failed: i64,
}

impl TaskIndex {
    pub(in crate::session) fn get(&self, id: &LosslessString) -> Option<&Task> {
        self.by_id.get(id).map(|entry| entry.task.as_ref())
    }

    pub(super) fn children(&self, parent: &session::Id) -> impl Iterator<Item = &Task> {
        self.by_parent
            .get(parent.as_lossless())
            .into_iter()
            .flat_map(|c| c.entries.values().map(Arc::as_ref))
    }
    pub(super) fn fingerprint(&self, child: &session::Id) -> Option<&LosslessString> {
        self.fingerprints.get(child.as_lossless())
    }

    pub(in crate::session) fn remove(&mut self, id: &LosslessString) {
        self.fingerprints.remove(id);
        if let Some(IndexedTask {
            task: old,
            listed: true,
        }) = self.by_id.remove(id)
        {
            let parent = old.parent_id.as_lossless();
            let children = self.by_parent.get_mut(parent).expect("indexed parent");
            children.entries.remove(&order_key(&old));
            children.count(&old.state, -1);
            if children.entries.is_empty() {
                self.by_parent.remove(parent);
            }
        }
    }

    pub(in crate::session) fn put<'a>(
        &mut self,
        row: &ycoding_store::session::Task,
        entry: Option<&Arc<SessionEntry>>,
        items: impl DoubleEndedIterator<Item = &'a review_fold::Folded> + Clone,
    ) -> Result<(), StoreError> {
        let mut task = task_from_row(row)?;
        apply_session(&mut task, entry.map(Arc::as_ref))?;
        review_fold::present_indexed(items, &mut task);
        let listed =
            entry.is_none_or(|entry| !entry.archived) || !super::view::is_terminal(&task.state);
        if self
            .by_id
            .get(&row.session_id)
            .is_some_and(|old| old.listed == listed && *old.task == task)
        {
            return Ok(());
        }
        self.remove(&row.session_id);
        if task.state == State::Waiting && task.question.is_some() {
            let model = entry
                .and_then(|entry| entry.info.model.as_ref())
                .map_or_else(|| row.model.value().clone(), |model| model.encode());
            self.fingerprints.insert(
                row.session_id.clone(),
                super::service::question_fingerprint(row, &model),
            );
        }
        let task = Arc::new(task);
        self.by_id.insert(
            row.session_id.clone(),
            IndexedTask {
                task: task.clone(),
                listed,
            },
        );
        if !listed {
            return Ok(());
        }
        if !self.by_parent.contains_key(&row.parent_id) {
            self.by_parent
                .insert(row.parent_id.clone(), Children::default());
        }
        let children = self
            .by_parent
            .get_mut(&row.parent_id)
            .expect("indexed parent");
        children.count(&task.state, 1);
        children.entries.insert(order_key(&task), task);
        Ok(())
    }
}

impl Children {
    fn count(&mut self, state: &State, delta: i64) {
        self.active += i64::from(!super::view::is_terminal(state)) * delta;
        self.running += i64::from(*state == State::Running) * delta;
        self.waiting += i64::from(*state == State::Waiting) * delta;
        self.paused += i64::from(*state == State::Paused) * delta;
        self.failed += i64::from(*state == State::Failed) * delta;
    }

    fn page(
        &self,
        limit: Option<usize>,
        cursor: Option<&ListAnchor>,
    ) -> Result<Listing, StoreError> {
        let limit = limit.unwrap_or(PAGE_SIZE).min(PAGE_SIZE);
        let backward = cursor.is_some_and(|anchor| anchor.direction == Direction::Previous);
        let anchor = cursor.map(anchor_key);
        let mut window = Vec::with_capacity(limit);
        let mut collect = |task: &Arc<Task>| {
            if window.len() == limit {
                return true;
            }
            window.push(task.as_ref().clone());
            false
        };
        let has_more = if backward {
            let end = anchor.expect("backward cursor");
            let more = self
                .entries
                .range(..end)
                .rev()
                .any(|(_, task)| collect(task));
            window.reverse();
            more
        } else {
            let lower = anchor.map_or(Bound::Unbounded, Bound::Excluded);
            self.entries
                .range((lower, Bound::Unbounded))
                .any(|(_, task)| collect(task))
        };
        let previous = window
            .first()
            .filter(|_| if backward { has_more } else { cursor.is_some() })
            .map(|task| anchor_of(task, Direction::Previous));
        let next = window
            .last()
            .filter(|_| if backward { cursor.is_some() } else { has_more })
            .map(|task| anchor_of(task, Direction::Next));
        Ok(Listing {
            data: window,
            summary: Summary {
                total: non_negative(self.entries.len() as i64)?,
                active: non_negative(self.active)?,
                running: non_negative(self.running)?,
                waiting: non_negative(self.waiting)?,
                paused: Some(non_negative(self.paused)?),
                failed: Some(non_negative(self.failed)?),
            },
            previous,
            next,
        })
    }
}

pub(super) fn apply_session(
    task: &mut Task,
    entry: Option<&SessionEntry>,
) -> Result<(), StoreError> {
    if let Some(entry) = entry {
        if let Some(model) = &entry.info.model {
            task.model = model.clone();
        }
        task.pinned_at = entry.pinned.map(non_negative).transpose()?;
    }
    Ok(())
}

fn non_negative(value: i64) -> Result<NonNegativeInt, StoreError> {
    NonNegativeInt::new(value).map_err(|error| StoreError::Record(Box::new(error)))
}

fn rank(state: &State) -> u8 {
    match state {
        State::Waiting | State::Paused => 0,
        State::Starting => 1,
        State::Running => 2,
        State::Cancelling | State::Supervising => 3,
        _ => 4,
    }
}

fn text(task: &Task) -> String {
    task.session_id.as_lossless().to_utf8().unwrap_or_default()
}

fn order_key(task: &Task) -> OrderKey {
    match task.pinned_at {
        Some(pinned) => (0, pinned.get(), 0, text(task)),
        None => (
            1,
            i64::from(rank(&task.state)),
            -task.time.updated.get(),
            text(task),
        ),
    }
}

fn anchor_key(anchor: &ListAnchor) -> OrderKey {
    let id = anchor
        .session_id
        .as_lossless()
        .to_utf8()
        .unwrap_or_default();
    match anchor.rank.0 {
        PINNED_RANK => (0, anchor.updated.get(), 0, id),
        rank => (1, i64::from(rank), -anchor.updated.get(), id),
    }
}

fn anchor_of(task: &Task, direction: Direction) -> ListAnchor {
    ListAnchor {
        rank: ListRank(
            task.pinned_at
                .map_or_else(|| rank(&task.state), |_| PINNED_RANK),
        ),
        updated: task.pinned_at.unwrap_or(task.time.updated),
        session_id: task.session_id.clone(),
        direction,
    }
}
