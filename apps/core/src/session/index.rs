use super::{
    completion::{ACTIVE_TASKS, goal_active},
    info, key,
    list::{Background, Order, Parent, Query, Scope, like},
    review_fold::{self, Folded},
};
use arc_swap::ArcSwapOption;
use std::{
    cmp::{Ordering, Reverse},
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    ops::Bound,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicU64, Ordering as AtomicOrdering},
    },
};
use ycoding_schema::{JsonValue, LosslessString, session, session_review};
use ycoding_store::{
    Client, Error, IndexOrder, IndexQuery, KeyPart, Snapshot, TableSpec, Versions, WeakClient,
    session::{
        Event, EventTable, NotificationTable, PendingTable, Session, SessionTable, Task, TaskTable,
    },
    tuple_key,
};

const PAGE: usize = 128;
const EXECUTION_STARTED: &str = "session.execution.started.1";
const EXECUTION_FAILED: &str = "session.execution.failed.1";

pub type UpdatedKey = (i64, String, LosslessString);
pub type PinnedKey = (u8, i64, Reverse<i64>, Reverse<String>, LosslessString);
pub type ActiveTimeKey = (Reverse<i64>, String, LosslessString);

#[derive(Clone, Debug)]
pub struct SessionEntry {
    pub info: session::Info,
    pub id_text: String,
    pub goal_active: bool,
    pub normalized_directory: Option<LosslessString>,
    pub title_text: String,
    pub title_lower: String,
    pub agent_lower: String,
    pub model_search_lower: Option<String>,
    pub updated: i64,
    pub active: i64,
    pub pinned: Option<i64>,
    pub archived: bool,
    pub is_dots_unattributed: bool,
}

impl SessionEntry {
    fn from_row(row: &Session) -> Result<Self, Error> {
        let info = info::from_row(row)?;
        let id_text = lossless_text(info.id.as_lossless());
        let title_text = lossless_text(&info.title);
        let title_lower = title_text.to_lowercase();
        let agent_lower = info
            .agent
            .as_ref()
            .map(lossless_text)
            .unwrap_or_default()
            .to_lowercase();
        let model_search_lower = info.model.as_ref().map(|model| {
            format!(
                "{}/{}{}{}",
                lossless_text(&model.provider_id.0),
                lossless_text(&model.id),
                model
                    .variant
                    .as_ref()
                    .map(|variant| format!("#{}", lossless_text(variant)))
                    .unwrap_or_default(),
                model
                    .profile
                    .as_ref()
                    .map(|profile| format!(" profile {}", lossless_text(&profile.0)))
                    .unwrap_or_default(),
            )
            .to_lowercase()
        });
        let updated = row.time_updated;
        let active = row.time_active.unwrap_or(updated);
        let pinned = row.time_pinned;
        let archived = row.time_archived.is_some();
        let is_dots_unattributed = info.origin == Some(session::Origin::DotsUnattributed);
        let normalized_directory =
            ycoding_store::workspace_view::normalize(info.location.directory.as_lossless());
        Ok(Self {
            info,
            id_text,
            goal_active: goal_active(row.autonomy.as_ref()),
            normalized_directory,
            title_text,
            title_lower,
            agent_lower,
            model_search_lower,
            updated,
            active,
            pinned,
            archived,
            is_dots_unattributed,
        })
    }

    pub fn matches_search(&self, needle_lower: &str, summary: bool) -> bool {
        if self.title_lower.contains(needle_lower) {
            return true;
        }
        if !summary {
            return false;
        }
        self.agent_lower.contains(needle_lower)
            || self
                .model_search_lower
                .as_deref()
                .is_some_and(|model| model.contains(needle_lower))
    }

    fn updated_key(&self) -> UpdatedKey {
        (
            self.updated,
            self.id_text.clone(),
            self.info.id.as_lossless().clone(),
        )
    }

    fn pinned_key(&self) -> PinnedKey {
        match self.pinned {
            Some(pinned) => (
                0,
                pinned,
                Reverse(self.updated),
                Reverse(self.id_text.clone()),
                self.info.id.as_lossless().clone(),
            ),
            None => (
                1,
                0,
                Reverse(self.updated),
                Reverse(self.id_text.clone()),
                self.info.id.as_lossless().clone(),
            ),
        }
    }

    fn active_time_key(&self) -> ActiveTimeKey {
        (
            Reverse(self.active),
            self.id_text.clone(),
            self.info.id.as_lossless().clone(),
        )
    }

    fn active_order_differs(&self, other: &Self) -> bool {
        self.updated != other.updated
            || self.active != other.active
            || self.pinned != other.pinned
            || self.archived != other.archived
            || self.is_dots_unattributed != other.is_dots_unattributed
            || self.info.project_id != other.info.project_id
            || self.info.location != other.info.location
            || self.info.parent_id != other.info.parent_id
            || self.info.title != other.info.title
            || self.info.agent != other.info.agent
            || self.info.model != other.info.model
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveTask {
    pub session_id: LosslessString,
    pub parent_id: LosslessString,
    pub state: LosslessString,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UndeliveredNotification {
    pub parent_id: LosslessString,
    pub task_session_id: LosslessString,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DurableOutstanding {
    pub owed: BTreeSet<LosslessString>,
    pub running: BTreeSet<LosslessString>,
    pub waiting: BTreeSet<LosslessString>,
    pub failed: BTreeSet<LosslessString>,
}

#[derive(Clone, Debug)]
struct SessionReviews {
    items: BTreeMap<session_review::Id, Folded>,
    last_seq: i64,
    open_count: usize,
}

impl SessionReviews {
    fn from_items(items: BTreeMap<session_review::Id, Folded>, last_seq: i64) -> Self {
        let open_count = items.values().filter(|item| item.is_open()).count();
        Self {
            items,
            last_seq,
            open_count,
        }
    }

    fn apply_event(&mut self, session_id: &session::Id, event: &Event) {
        if event.seq <= self.last_seq {
            return;
        }
        review_fold::apply(&mut self.items, session_id, event);
        self.last_seq = event.seq;
        self.open_count = self.items.values().filter(|item| item.is_open()).count();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ExecutionMarker {
    seq: i64,
    created: i64,
    id: LosslessString,
    failed: bool,
}

#[derive(Clone)]
pub struct SessionIndexSnapshot {
    pub revision: u64,
    pub active_order_revision: u64,
    pub project_active_revision: BTreeMap<LosslessString, u64>,
    pub directory_active_revision: BTreeMap<LosslessString, u64>,
    pub normalized_directory_active_revision: BTreeMap<LosslessString, u64>,
    versions: Option<Versions>,
    pub by_id: BTreeMap<LosslessString, Arc<SessionEntry>>,
    pub by_updated: BTreeSet<UpdatedKey>,
    pub by_pinned: BTreeSet<PinnedKey>,
    pub by_active_time: BTreeSet<ActiveTimeKey>,
    pub by_project: BTreeMap<LosslessString, BTreeSet<LosslessString>>,
    pub by_directory: BTreeMap<LosslessString, BTreeSet<LosslessString>>,
    pub by_workspace: BTreeMap<LosslessString, BTreeSet<LosslessString>>,
    pub children_by_parent: BTreeMap<LosslessString, BTreeSet<LosslessString>>,
    pub root_by_id: HashMap<LosslessString, LosslessString>,
    pub roots_with_open_reviews: BTreeSet<LosslessString>,
    pub active_goal_sessions: BTreeSet<LosslessString>,
    pub pending_sessions: BTreeSet<LosslessString>,
    pub active_tasks: BTreeMap<LosslessString, ActiveTask>,
    pub undelivered_notifications: BTreeMap<LosslessString, UndeliveredNotification>,
    pub failed_roots: BTreeSet<LosslessString>,
    reviews_by_session: BTreeMap<LosslessString, Arc<SessionReviews>>,
    execution_markers: BTreeMap<LosslessString, ExecutionMarker>,
}

impl SessionIndexSnapshot {
    pub fn get(&self, id: &LosslessString) -> Option<&Arc<SessionEntry>> {
        self.by_id.get(id)
    }

    pub fn root_id_of(&self, id: &LosslessString) -> Option<&LosslessString> {
        self.root_by_id.get(id)
    }

    pub fn ancestors_of(
        &self,
        ids: impl IntoIterator<Item = LosslessString>,
    ) -> BTreeSet<LosslessString> {
        let mut family = BTreeSet::new();
        for id in ids {
            let mut current = id;
            while family.insert(current.clone()) {
                match self
                    .by_id
                    .get(&current)
                    .and_then(|entry| entry.info.parent_id.as_ref())
                {
                    Some(parent) => current = parent.as_lossless().clone(),
                    None => break,
                }
            }
        }
        family
    }

    pub fn children_of(&self, parent_id: &LosslessString) -> Vec<Arc<SessionEntry>> {
        self.children_by_parent
            .get(parent_id)
            .map(|children| {
                children
                    .iter()
                    .filter_map(|child_id| self.by_id.get(child_id).cloned())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn open_review_roots(&self) -> &BTreeSet<LosslessString> {
        &self.roots_with_open_reviews
    }

    pub fn open_reviews_for_root(&self, root_id: &LosslessString) -> Vec<Folded> {
        if !self.roots_with_open_reviews.contains(root_id) {
            return Vec::new();
        }
        let mut open = BTreeMap::new();
        for member in self.family_members(root_id) {
            if self.by_id.get(&member).is_none_or(|entry| entry.archived) {
                continue;
            }
            if let Some(reviews) = self.reviews_by_session.get(&member) {
                for (item_id, item) in &reviews.items {
                    if item.is_open() {
                        open.insert(item_id.clone(), item.clone());
                    }
                }
            }
        }
        open.into_values().collect()
    }

    pub fn has_any_open_review_in_family(&self, root_id: &LosslessString) -> bool {
        if self.reviews_by_session.is_empty() {
            return false;
        }
        for member in self.family_members(root_id) {
            if self
                .reviews_by_session
                .get(&member)
                .is_some_and(|reviews| reviews.open_count > 0)
            {
                return true;
            }
        }
        false
    }

    pub fn open_reviews_all_unarchived(&self) -> Vec<Folded> {
        if self.reviews_by_session.is_empty() {
            return Vec::new();
        }
        let mut open = BTreeMap::new();
        for (session_id, reviews) in &self.reviews_by_session {
            if reviews.open_count == 0
                || self
                    .by_id
                    .get(session_id)
                    .is_none_or(|entry| entry.archived)
            {
                continue;
            }
            for (item_id, item) in &reviews.items {
                if item.is_open() {
                    open.insert(item_id.clone(), item.clone());
                }
            }
        }
        open.into_values().collect()
    }

    pub fn outstanding_durable(&self, include_failures: bool) -> DurableOutstanding {
        let mut owed = BTreeSet::new();
        let mut running = BTreeSet::new();
        let mut waiting = BTreeSet::new();
        for task in self.active_tasks.values() {
            owed.insert(task.session_id.clone());
            if task.state.as_str() == Some("waiting") {
                waiting.insert(task.session_id.clone());
            }
            if matches!(
                task.state.as_str(),
                Some("starting" | "running" | "cancelling")
            ) {
                running.insert(task.session_id.clone());
            }
        }
        for notice in self.undelivered_notifications.values() {
            owed.insert(notice.parent_id.clone());
        }
        owed.extend(self.active_goal_sessions.iter().cloned());
        owed.extend(self.pending_sessions.iter().cloned());
        let failed = if include_failures {
            self.failed_roots.clone()
        } else {
            BTreeSet::new()
        };
        DurableOutstanding {
            owed,
            running,
            waiting,
            failed,
        }
    }

    pub fn list(&self, query: &Query) -> Vec<session::Info> {
        let limit = query.limit.unwrap_or(usize::MAX);
        if limit == 0 {
            return Vec::new();
        }
        let backward = query
            .anchor
            .as_ref()
            .is_some_and(|anchor| anchor.direction.as_str() == Some("previous"));
        let ascending = (query.order == Order::Ascending) != backward;
        let pattern = query
            .search
            .as_ref()
            .filter(|search| !search.is_empty())
            .map(|search| {
                let mut pattern = vec!['%'];
                pattern.extend(lossless_text(search).chars());
                pattern.push('%');
                pattern
            });
        let anchor_spec = query
            .anchor
            .as_ref()
            .map(|anchor| (anchor.time.get(), lossless_text(anchor.id.as_lossless())));

        let workspace_filter = query.workspace.as_ref().filter(|w| !w.is_empty());
        if let Some(workspace) = workspace_filter
            && !self.by_workspace.contains_key(workspace)
        {
            return Vec::new();
        }
        match &query.scope {
            Scope::All => {}
            Scope::Directory(directory) => {
                if !self.by_directory.contains_key(directory) {
                    return Vec::new();
                }
            }
            Scope::Project(project) => {
                if !self.by_project.contains_key(project) {
                    return Vec::new();
                }
            }
        }
        if let Some(Parent::Child(parent)) = &query.parent {
            let Some(children) = self.children_by_parent.get(parent.as_lossless()) else {
                return Vec::new();
            };
            if children.len() * 4 <= self.by_updated.len() {
                let mut rows = children
                    .iter()
                    .filter_map(|id| self.by_id.get(id))
                    .filter(|entry| entry_matches_list_query(entry, query, pattern.as_deref()))
                    .filter(|entry| {
                        anchor_spec.as_ref().is_none_or(|(time, id)| {
                            let position = compare_entry(entry, *time, id);
                            if ascending {
                                position == Ordering::Greater
                            } else {
                                position == Ordering::Less
                            }
                        })
                    })
                    .collect::<Vec<_>>();
                rows.sort_by(|left, right| {
                    let order = compare_entry(left, right.updated as f64, &right.id_text);
                    if ascending { order } else { order.reverse() }
                });
                rows.truncate(limit);
                if backward {
                    rows.reverse();
                }
                return rows.into_iter().map(|entry| entry.info.clone()).collect();
            }
        }

        let mut results = Vec::with_capacity(limit.min(256));
        if ascending {
            let lower = match &anchor_spec {
                None => Bound::Unbounded,
                Some((time, _)) => {
                    if !time.is_finite() {
                        Bound::Unbounded
                    } else if *time > i64::MAX as f64 {
                        return Vec::new();
                    } else if *time <= i64::MIN as f64 {
                        Bound::Unbounded
                    } else {
                        Bound::Included((
                            time.floor() as i64,
                            String::new(),
                            LosslessString::default(),
                        ))
                    }
                }
            };
            for (_, _, id) in self.by_updated.range((lower, Bound::Unbounded)) {
                let Some(entry) = self.by_id.get(id) else {
                    continue;
                };
                if let Some((time, anchor_id)) = &anchor_spec
                    && compare_entry(entry, *time, anchor_id) != Ordering::Greater
                {
                    continue;
                }
                if !entry_matches_list_query(entry, query, pattern.as_deref()) {
                    continue;
                }
                results.push(entry.info.clone());
                if results.len() >= limit {
                    break;
                }
            }
        } else {
            let upper = match &anchor_spec {
                None => Bound::Unbounded,
                Some((time, _)) => {
                    if !time.is_finite() {
                        Bound::Unbounded
                    } else if *time < i64::MIN as f64 {
                        return Vec::new();
                    } else if *time >= i64::MAX as f64 {
                        Bound::Unbounded
                    } else {
                        match (time.ceil() as i64).checked_add(1) {
                            Some(next) => {
                                Bound::Excluded((next, String::new(), LosslessString::default()))
                            }
                            None => Bound::Unbounded,
                        }
                    }
                }
            };
            for (_, _, id) in self.by_updated.range((Bound::Unbounded, upper)).rev() {
                let Some(entry) = self.by_id.get(id) else {
                    continue;
                };
                if let Some((time, anchor_id)) = &anchor_spec
                    && compare_entry(entry, *time, anchor_id) != Ordering::Less
                {
                    continue;
                }
                if !entry_matches_list_query(entry, query, pattern.as_deref()) {
                    continue;
                }
                results.push(entry.info.clone());
                if results.len() >= limit {
                    break;
                }
            }
        }
        if backward {
            results.reverse();
        }
        results
    }

    fn family_members(&self, root_id: &LosslessString) -> Vec<LosslessString> {
        if !self.by_id.contains_key(root_id) {
            return Vec::new();
        }
        let mut members = vec![root_id.clone()];
        let mut seen = BTreeSet::from([root_id.clone()]);
        let mut cursor = 0;
        while cursor < members.len() {
            let current = members[cursor].clone();
            cursor += 1;
            if let Some(children) = self.children_by_parent.get(&current) {
                for child in children {
                    if seen.insert(child.clone()) {
                        members.push(child.clone());
                    }
                }
            }
        }
        members
    }

    fn insert_entry(&mut self, entry: Arc<SessionEntry>) {
        let id = entry.info.id.as_lossless().clone();
        self.by_updated.insert(entry.updated_key());
        self.by_pinned.insert(entry.pinned_key());
        self.by_active_time.insert(entry.active_time_key());
        self.by_project
            .entry(entry.info.project_id.as_lossless().clone())
            .or_default()
            .insert(id.clone());
        self.by_directory
            .entry(entry.info.location.directory.as_lossless().clone())
            .or_default()
            .insert(id.clone());
        if let Some(workspace) = &entry.info.location.workspace_id {
            self.by_workspace
                .entry(workspace.as_lossless().clone())
                .or_default()
                .insert(id.clone());
        }
        if let Some(parent) = &entry.info.parent_id {
            self.children_by_parent
                .entry(parent.as_lossless().clone())
                .or_default()
                .insert(id.clone());
        }
        if entry.goal_active {
            self.active_goal_sessions.insert(id.clone());
        }
        self.by_id.insert(id, entry);
    }

    fn remove_entry_indexes(&mut self, old: &SessionEntry) {
        let id = old.info.id.as_lossless();
        self.by_updated.remove(&old.updated_key());
        self.by_pinned.remove(&old.pinned_key());
        self.by_active_time.remove(&old.active_time_key());
        remove_from_set_map(&mut self.by_project, old.info.project_id.as_lossless(), id);
        remove_from_set_map(
            &mut self.by_directory,
            old.info.location.directory.as_lossless(),
            id,
        );
        if let Some(workspace) = &old.info.location.workspace_id {
            remove_from_set_map(&mut self.by_workspace, workspace.as_lossless(), id);
        }
        if let Some(parent) = &old.info.parent_id {
            remove_from_set_map(&mut self.children_by_parent, parent.as_lossless(), id);
        }
        self.active_goal_sessions.remove(id);
    }

    fn bump_scope_revisions(&mut self, entry: &SessionEntry) {
        let project = self
            .project_active_revision
            .entry(entry.info.project_id.as_lossless().clone())
            .or_insert(0);
        *project = project.saturating_add(1);
        let directory = self
            .directory_active_revision
            .entry(entry.info.location.directory.as_lossless().clone())
            .or_insert(0);
        *directory = directory.saturating_add(1);
        if let Some(normalized) = &entry.normalized_directory {
            let norm = self
                .normalized_directory_active_revision
                .entry(normalized.clone())
                .or_insert(0);
            *norm = norm.saturating_add(1);
        }
    }

    fn upsert_session(&mut self, entry: Arc<SessionEntry>) -> (Option<LosslessString>, bool) {
        let id = entry.info.id.as_lossless().clone();
        let old_root = self.root_by_id.get(&id).cloned();
        let old = self.by_id.remove(&id);
        let order_changed = match &old {
            Some(old) => {
                let changed = old.active_order_differs(&entry);
                self.remove_entry_indexes(old);
                changed
            }
            None => true,
        };
        if order_changed {
            if let Some(old) = &old {
                self.bump_scope_revisions(old);
            }
            self.bump_scope_revisions(&entry);
        }
        self.insert_entry(entry);
        (old_root, order_changed)
    }

    fn remove_session(&mut self, id: &LosslessString) -> (Option<LosslessString>, bool) {
        let old_root = self.root_by_id.remove(id);
        let Some(old) = self.by_id.remove(id) else {
            self.reviews_by_session.remove(id);
            self.execution_markers.remove(id);
            self.pending_sessions.remove(id);
            self.active_tasks
                .retain(|k, task| k != id && &task.parent_id != id);
            self.undelivered_notifications
                .retain(|_, notice| &notice.parent_id != id && &notice.task_session_id != id);
            return (old_root, false);
        };
        self.bump_scope_revisions(&old);
        self.remove_entry_indexes(&old);
        self.reviews_by_session.remove(id);
        self.execution_markers.remove(id);
        self.pending_sessions.remove(id);
        self.active_tasks
            .retain(|k, task| k != id && &task.parent_id != id);
        self.undelivered_notifications
            .retain(|_, notice| &notice.parent_id != id && &notice.task_session_id != id);
        self.roots_with_open_reviews.remove(id);
        self.failed_roots.remove(id);
        (old_root, true)
    }

    fn recompute_roots_for_subtree(
        &mut self,
        seeds: impl IntoIterator<Item = LosslessString>,
    ) -> BTreeSet<LosslessString> {
        let mut queue = VecDeque::new();
        let mut visited = BTreeSet::new();
        let mut affected_roots = BTreeSet::new();
        for seed in seeds {
            if let Some(old_root) = self.root_by_id.get(&seed) {
                affected_roots.insert(old_root.clone());
            }
            if visited.insert(seed.clone()) {
                queue.push_back(seed);
            }
        }
        while let Some(id) = queue.pop_front() {
            if let Some(children) = self.children_by_parent.get(&id) {
                for child in children {
                    if let Some(old_root) = self.root_by_id.get(child) {
                        affected_roots.insert(old_root.clone());
                    }
                    if visited.insert(child.clone()) {
                        queue.push_back(child.clone());
                    }
                }
            }
            if let Some(root) = self.resolve_root(&id) {
                affected_roots.insert(root.clone());
                self.root_by_id.insert(id, root);
            } else {
                self.root_by_id.remove(&id);
            }
        }
        affected_roots
    }

    fn rebuild_all_roots(&mut self) {
        self.root_by_id.clear();
        let ids: Vec<LosslessString> = self.by_id.keys().cloned().collect();
        for id in ids {
            if let Some(root) = self.resolve_root(&id) {
                self.root_by_id.insert(id, root);
            }
        }
    }

    fn resolve_root(&self, id: &LosslessString) -> Option<LosslessString> {
        let mut current = self.by_id.get(id)?;
        let mut seen = BTreeSet::from([id.clone()]);
        while let Some(parent) = &current.info.parent_id {
            let parent_id = parent.as_lossless();
            if !seen.insert(parent_id.clone()) {
                return None;
            }
            current = self.by_id.get(parent_id)?;
        }
        Some(current.info.id.as_lossless().clone())
    }

    fn recompute_root_aggregates(&mut self, root_id: &LosslessString) {
        if !self.by_id.contains_key(root_id) {
            self.roots_with_open_reviews.remove(root_id);
            self.failed_roots.remove(root_id);
            return;
        }
        let members = self.family_members(root_id);
        let has_open = members.iter().any(|member| {
            self.by_id.get(member).is_some_and(|entry| !entry.archived)
                && self
                    .reviews_by_session
                    .get(member)
                    .is_some_and(|reviews| reviews.open_count > 0)
        });
        if has_open {
            self.roots_with_open_reviews.insert(root_id.clone());
        } else {
            self.roots_with_open_reviews.remove(root_id);
        }
        let latest_exec = members
            .iter()
            .filter_map(|member| self.execution_markers.get(member))
            .max_by(|left, right| (left.created, &left.id).cmp(&(right.created, &right.id)));
        if latest_exec.is_some_and(|marker| marker.failed) {
            self.failed_roots.insert(root_id.clone());
        } else {
            self.failed_roots.remove(root_id);
        }
    }

    fn rebuild_all_root_aggregates(&mut self) {
        self.roots_with_open_reviews.clear();
        self.failed_roots.clear();
        for (session_id, reviews) in &self.reviews_by_session {
            if reviews.open_count > 0
                && self
                    .by_id
                    .get(session_id)
                    .is_some_and(|entry| !entry.archived)
                && let Some(root) = self.root_by_id.get(session_id)
            {
                self.roots_with_open_reviews.insert(root.clone());
            }
        }
        let mut latest_by_root: BTreeMap<&LosslessString, &ExecutionMarker> = BTreeMap::new();
        for (session_id, marker) in &self.execution_markers {
            let Some(root) = self.root_by_id.get(session_id) else {
                continue;
            };
            latest_by_root
                .entry(root)
                .and_modify(|current| {
                    if (marker.created, &marker.id) > (current.created, &current.id) {
                        *current = marker;
                    }
                })
                .or_insert(marker);
        }
        for (root, marker) in latest_by_root {
            if marker.failed {
                self.failed_roots.insert(root.clone());
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
struct DirtyTables {
    session: bool,
    task: bool,
    notification: bool,
    pending: bool,
    event: bool,
}

impl DirtyTables {
    fn from_slice(changed: &[&'static str]) -> Self {
        let mut dirty = Self::default();
        for &name in changed {
            if name == SessionTable::NAME {
                dirty.session = true;
            } else if name == TaskTable::NAME {
                dirty.task = true;
            } else if name == NotificationTable::NAME {
                dirty.notification = true;
            } else if name == PendingTable::NAME {
                dirty.pending = true;
            } else if name == EventTable::NAME {
                dirty.event = true;
            }
        }
        dirty
    }

    fn any(self) -> bool {
        self.session || self.task || self.notification || self.pending || self.event
    }

    fn any_state(self) -> bool {
        self.session || self.task || self.notification || self.pending
    }

    fn merge(&mut self, other: Self) {
        self.session |= other.session;
        self.task |= other.task;
        self.notification |= other.notification;
        self.pending |= other.pending;
        self.event |= other.event;
    }

    fn all() -> Self {
        Self {
            session: true,
            task: true,
            notification: true,
            pending: true,
            event: true,
        }
    }
}

#[derive(Clone, Copy)]
struct CatalogSupport {
    session: bool,
    task: bool,
    notification: bool,
    pending: bool,
    event: bool,
}

impl CatalogSupport {
    fn from_client(client: &Client) -> Self {
        let has = |name: &str| client.catalog().tables().iter().any(|t| t.name == name);
        Self {
            session: has(SessionTable::NAME),
            task: has(TaskTable::NAME),
            notification: has(NotificationTable::NAME),
            pending: has(PendingTable::NAME),
            event: has(EventTable::NAME),
        }
    }

    fn watched_state_tables(self) -> Vec<&'static str> {
        let mut tables = Vec::with_capacity(4);
        if self.session {
            tables.push(SessionTable::NAME);
        }
        if self.task {
            tables.push(TaskTable::NAME);
        }
        if self.notification {
            tables.push(NotificationTable::NAME);
        }
        if self.pending {
            tables.push(PendingTable::NAME);
        }
        tables
    }
}

#[derive(Default)]
struct IndexState {
    last_commit_dirty: DirtyTables,
    unattributed_dirty: DirtyTables,
}

struct RegistryEntry {
    client: WeakClient,
    index: Weak<SessionIndex>,
}

pub struct SessionIndex {
    client: WeakClient,
    support: CatalogSupport,
    watched_tables: Vec<&'static str>,
    current: ArcSwapOption<SessionIndexSnapshot>,
    event_commit_seq: AtomicU64,
    event_applied_seq: AtomicU64,
    state: Mutex<IndexState>,
}

impl SessionIndex {
    pub fn for_client(client: &Client) -> Arc<Self> {
        static REGISTRY: OnceLock<Mutex<BTreeMap<usize, RegistryEntry>>> = OnceLock::new();
        let mut registry = REGISTRY
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        registry
            .retain(|_, entry| entry.index.strong_count() > 0 && entry.client.upgrade().is_some());
        let identity = std::ptr::from_ref(client.metadata()).addr();
        if let Some(entry) = registry.get(&identity)
            && entry.client.refers_to(client)
            && let Some(index) = entry.index.upgrade()
        {
            return index;
        }
        let support = CatalogSupport::from_client(client);
        let watched_tables = support.watched_state_tables();
        let index = Arc::new(Self {
            client: client.downgrade(),
            support,
            watched_tables,
            current: ArcSwapOption::empty(),
            event_commit_seq: AtomicU64::new(0),
            event_applied_seq: AtomicU64::new(0),
            state: Mutex::default(),
        });
        registry.insert(
            identity,
            RegistryEntry {
                client: client.downgrade(),
                index: Arc::downgrade(&index),
            },
        );
        index.attach_observers(client);
        index
    }

    fn attach_observers(self: &Arc<Self>, client: &Client) {
        let on_commit = Arc::clone(self);
        client.observe_commits(move |changed| {
            let dirty = DirtyTables::from_slice(changed);
            if !dirty.any() {
                return true;
            }
            if dirty.event {
                on_commit
                    .event_commit_seq
                    .fetch_add(1, AtomicOrdering::AcqRel);
            }
            let mut state = on_commit
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let previous = state.last_commit_dirty;
            state.unattributed_dirty.merge(previous);
            state.last_commit_dirty = dirty;
            true
        });

        let on_events = Arc::clone(self);
        client.observe_events(move |events| {
            let mut state = on_events
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let this_dirty = std::mem::take(&mut state.last_commit_dirty);
            let commit_seq = on_events.event_commit_seq.load(AtomicOrdering::Acquire);
            let Some(existing) = on_events.current.load_full() else {
                state.unattributed_dirty = DirtyTables::default();
                on_events
                    .event_applied_seq
                    .store(commit_seq, AtomicOrdering::Release);
                return true;
            };
            let has_indexed_event = events.iter().any(is_indexed_event);
            let needs_update =
                has_indexed_event || this_dirty.any_state() || state.unattributed_dirty.any();
            if !needs_update {
                on_events
                    .event_applied_seq
                    .store(commit_seq, AtomicOrdering::Release);
                return true;
            }
            let Some(client) = on_events.client.upgrade() else {
                return false;
            };
            if on_events
                .apply_events_locked(
                    &client, &mut state, existing, events, this_dirty, commit_seq,
                )
                .is_err()
            {
                state.unattributed_dirty.merge(this_dirty);
                state.unattributed_dirty.event = true;
            }
            true
        });
    }

    pub fn snapshot(&self, client: &Client) -> Result<Arc<SessionIndexSnapshot>, Error> {
        let applied = self.event_applied_seq.load(AtomicOrdering::Acquire);
        let committed = self.event_commit_seq.load(AtomicOrdering::Acquire);
        if applied == committed
            && let Some(snap) = self.current.load_full()
            && snap
                .versions
                .as_ref()
                .is_some_and(|versions| client.versions_current(versions))
            && self.event_commit_seq.load(AtomicOrdering::Acquire) == committed
        {
            return Ok(snap);
        }
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let commit_seq = self.event_commit_seq.load(AtomicOrdering::Acquire);
        let applied = self.event_applied_seq.load(AtomicOrdering::Acquire);
        if applied == commit_seq
            && let Some(snap) = self.current.load_full()
            && snap
                .versions
                .as_ref()
                .is_some_and(|versions| client.versions_current(versions))
        {
            return Ok(snap);
        }
        let last = std::mem::take(&mut state.last_commit_dirty);
        state.unattributed_dirty.merge(last);
        let db_snap = client.snapshot()?;
        let versions = db_snap.versions(&self.watched_tables);
        let next = match self.current.load_full() {
            None => self.hydrate(&db_snap, versions, 1)?,
            Some(existing) => {
                let mut dirty = std::mem::take(&mut state.unattributed_dirty);
                if !dirty.any() {
                    dirty = DirtyTables::all();
                }
                self.refresh_tables(&db_snap, versions, &existing, dirty)?
            }
        };
        let next = Arc::new(next);
        self.current.store(Some(Arc::clone(&next)));
        self.event_applied_seq
            .store(commit_seq, AtomicOrdering::Release);
        Ok(next)
    }

    pub fn get_cached(
        &self,
        client: &Client,
        id: &session::Id,
    ) -> Result<Option<Arc<SessionEntry>>, Error> {
        Ok(self.snapshot(client)?.get(id.as_lossless()).cloned())
    }

    pub fn root_id_of(
        &self,
        client: &Client,
        id: &LosslessString,
    ) -> Result<Option<LosslessString>, Error> {
        Ok(self.snapshot(client)?.root_id_of(id).cloned())
    }

    pub fn children_of(
        &self,
        client: &Client,
        parent_id: &LosslessString,
    ) -> Result<Vec<Arc<SessionEntry>>, Error> {
        Ok(self.snapshot(client)?.children_of(parent_id))
    }

    fn apply_events_locked(
        &self,
        client: &Client,
        state: &mut IndexState,
        existing: Arc<SessionIndexSnapshot>,
        events: &[Event],
        this_dirty: DirtyTables,
        commit_seq: u64,
    ) -> Result<(), Error> {
        let db_snap = client.snapshot()?;
        let versions = db_snap.versions(&self.watched_tables);
        let unattributed = std::mem::take(&mut state.unattributed_dirty);
        let mut next = if unattributed.any() {
            self.refresh_tables(&db_snap, versions, &existing, unattributed)?
        } else {
            let mut cloned = (*existing).clone();
            cloned.revision = existing.revision.saturating_add(1);
            cloned.versions = versions;
            cloned
        };

        let mut affected_sessions = BTreeSet::new();
        for event in events {
            affected_sessions.insert(event.aggregate_id.clone());
            if event.type_.as_str() == Some("session.task.updated.1") {
                if let Some(parent) = extract_task_parent(&event.data) {
                    affected_sessions.insert(parent);
                }
                if let Some(task) = next.active_tasks.get(&event.aggregate_id) {
                    affected_sessions.insert(task.parent_id.clone());
                }
            }
            if event.type_.as_str() == Some("session.deleted.2")
                && let Some(entry) = next.by_id.get(&event.aggregate_id)
                && let Some(parent) = &entry.info.parent_id
            {
                affected_sessions.insert(parent.as_lossless().clone());
            }
        }

        let mut roots_to_recompute = BTreeSet::new();
        let mut root_seeds = Vec::new();
        let mut active_order_changed = false;

        if this_dirty.session && !unattributed.session && self.support.session {
            for sid in &affected_sessions {
                match db_snap.get::<SessionTable>(&key(sid))? {
                    Some(row) => {
                        let entry = Arc::new(SessionEntry::from_row(&row)?);
                        let (old_root, changed) = next.upsert_session(entry);
                        active_order_changed |= changed;
                        if let Some(old_root) = old_root {
                            roots_to_recompute.insert(old_root);
                        }
                        root_seeds.push(sid.clone());
                    }
                    None => {
                        let (old_root, removed) = next.remove_session(sid);
                        active_order_changed |= removed;
                        if let Some(old_root) = old_root {
                            roots_to_recompute.insert(old_root);
                        }
                        root_seeds.push(sid.clone());
                    }
                }
            }
            if !root_seeds.is_empty() {
                roots_to_recompute.extend(next.recompute_roots_for_subtree(root_seeds));
            }
        }

        if this_dirty.task && !unattributed.task && self.support.task {
            for sid in &affected_sessions {
                match db_snap.get::<TaskTable>(&key(sid))? {
                    Some(task) if is_active_task(&task) => {
                        next.active_tasks.insert(
                            sid.clone(),
                            ActiveTask {
                                session_id: task.session_id,
                                parent_id: task.parent_id,
                                state: task.state,
                            },
                        );
                    }
                    _ => {
                        next.active_tasks.remove(sid);
                    }
                }
            }
        }

        if this_dirty.pending && !unattributed.pending && self.support.pending {
            for sid in &affected_sessions {
                if has_pending_for_session(&db_snap, sid)? {
                    next.pending_sessions.insert(sid.clone());
                } else {
                    next.pending_sessions.remove(sid);
                }
            }
        }

        if this_dirty.notification && !unattributed.notification && self.support.notification {
            next.undelivered_notifications = load_undelivered_notifications(&db_snap)?;
        }

        if !unattributed.event {
            for event in events {
                let Some(event_type) = event.type_.as_str() else {
                    continue;
                };
                if !next.by_id.contains_key(&event.aggregate_id) {
                    continue;
                }
                if review_fold::is_review_event(event_type)
                    && let Ok(session_id) = session::Id::new(event.aggregate_id.clone())
                {
                    let mut reviews = next
                        .reviews_by_session
                        .get(&event.aggregate_id)
                        .map(|existing| (**existing).clone())
                        .unwrap_or_else(|| SessionReviews {
                            items: BTreeMap::new(),
                            last_seq: -1,
                            open_count: 0,
                        });
                    reviews.apply_event(&session_id, event);
                    if reviews.items.is_empty() {
                        next.reviews_by_session.remove(&event.aggregate_id);
                    } else {
                        next.reviews_by_session
                            .insert(event.aggregate_id.clone(), Arc::new(reviews));
                    }
                    if let Some(root) = next.root_by_id.get(&event.aggregate_id) {
                        roots_to_recompute.insert(root.clone());
                    }
                } else if event_type == EXECUTION_STARTED || event_type == EXECUTION_FAILED {
                    let should_update = next
                        .execution_markers
                        .get(&event.aggregate_id)
                        .is_none_or(|current| event.seq > current.seq);
                    if should_update {
                        next.execution_markers.insert(
                            event.aggregate_id.clone(),
                            ExecutionMarker {
                                seq: event.seq,
                                created: event.created,
                                id: event.id.clone(),
                                failed: event_type == EXECUTION_FAILED,
                            },
                        );
                        if let Some(root) = next.root_by_id.get(&event.aggregate_id) {
                            roots_to_recompute.insert(root.clone());
                        }
                    }
                }
            }
        }

        for root in &roots_to_recompute {
            next.recompute_root_aggregates(root);
        }
        if active_order_changed {
            next.active_order_revision = next.active_order_revision.saturating_add(1);
        }

        self.current.store(Some(Arc::new(next)));
        self.event_applied_seq
            .store(commit_seq, AtomicOrdering::Release);
        Ok(())
    }

    fn hydrate(
        &self,
        snapshot: &Snapshot,
        versions: Option<Versions>,
        revision: u64,
    ) -> Result<SessionIndexSnapshot, Error> {
        let mut index = SessionIndexSnapshot {
            revision,
            active_order_revision: revision,
            project_active_revision: BTreeMap::new(),
            directory_active_revision: BTreeMap::new(),
            normalized_directory_active_revision: BTreeMap::new(),
            versions,
            by_id: BTreeMap::new(),
            by_updated: BTreeSet::new(),
            by_pinned: BTreeSet::new(),
            by_active_time: BTreeSet::new(),
            by_project: BTreeMap::new(),
            by_directory: BTreeMap::new(),
            by_workspace: BTreeMap::new(),
            children_by_parent: BTreeMap::new(),
            root_by_id: HashMap::new(),
            roots_with_open_reviews: BTreeSet::new(),
            active_goal_sessions: BTreeSet::new(),
            pending_sessions: BTreeSet::new(),
            active_tasks: BTreeMap::new(),
            undelivered_notifications: BTreeMap::new(),
            failed_roots: BTreeSet::new(),
            reviews_by_session: BTreeMap::new(),
            execution_markers: BTreeMap::new(),
        };

        if self.support.session {
            visit::<SessionTable>(snapshot, |row| {
                let entry = Arc::new(SessionEntry::from_row(&row)?);
                index.insert_entry(entry);
                Ok(())
            })?;
            index.rebuild_all_roots();
        }
        if self.support.task {
            index.active_tasks = load_active_tasks(snapshot)?;
        }
        if self.support.notification {
            index.undelivered_notifications = load_undelivered_notifications(snapshot)?;
        }
        if self.support.pending {
            index.pending_sessions = load_pending_sessions(snapshot)?;
        }
        if self.support.event && self.support.session {
            let session_ids: Vec<LosslessString> = index.by_id.keys().cloned().collect();
            for sid in &session_ids {
                let (items, last_seq) = review_fold::fold_session(snapshot, sid)?;
                if !items.is_empty() {
                    index.reviews_by_session.insert(
                        sid.clone(),
                        Arc::new(SessionReviews::from_items(items, last_seq)),
                    );
                }
                if let Some(marker) = latest_execution_marker(snapshot, sid)? {
                    index.execution_markers.insert(sid.clone(), marker);
                }
            }
            index.rebuild_all_root_aggregates();
        }

        Ok(index)
    }

    fn refresh_tables(
        &self,
        snapshot: &Snapshot,
        versions: Option<Versions>,
        existing: &SessionIndexSnapshot,
        dirty: DirtyTables,
    ) -> Result<SessionIndexSnapshot, Error> {
        let mut next = existing.clone();
        next.revision = existing.revision.saturating_add(1);
        next.versions = versions;

        let mut rebuild_aggregates = false;
        if dirty.session && self.support.session {
            let mut present = BTreeSet::new();
            let mut order_changed = false;
            visit::<SessionTable>(snapshot, |row| {
                let entry = Arc::new(SessionEntry::from_row(&row)?);
                present.insert(row.id.clone());
                let (_, changed) = next.upsert_session(entry);
                order_changed |= changed;
                Ok(())
            })?;
            let removed: Vec<LosslessString> = next
                .by_id
                .keys()
                .filter(|id| !present.contains(*id))
                .cloned()
                .collect();
            for id in removed {
                let (_, was_removed) = next.remove_session(&id);
                order_changed |= was_removed;
            }
            next.rebuild_all_roots();
            if order_changed {
                next.active_order_revision = next.active_order_revision.saturating_add(1);
            }
            rebuild_aggregates = true;
        }
        if dirty.task && self.support.task {
            next.active_tasks = load_active_tasks(snapshot)?;
        }
        if dirty.notification && self.support.notification {
            next.undelivered_notifications = load_undelivered_notifications(snapshot)?;
        }
        if dirty.pending && self.support.pending {
            next.pending_sessions = load_pending_sessions(snapshot)?;
        }
        if dirty.event && self.support.event && self.support.session {
            next.reviews_by_session.clear();
            next.execution_markers.clear();
            let session_ids: Vec<LosslessString> = next.by_id.keys().cloned().collect();
            for sid in &session_ids {
                let (items, last_seq) = review_fold::fold_session(snapshot, sid)?;
                if !items.is_empty() {
                    next.reviews_by_session.insert(
                        sid.clone(),
                        Arc::new(SessionReviews::from_items(items, last_seq)),
                    );
                }
                if let Some(marker) = latest_execution_marker(snapshot, sid)? {
                    next.execution_markers.insert(sid.clone(), marker);
                }
            }
            rebuild_aggregates = true;
        }
        if rebuild_aggregates {
            next.rebuild_all_root_aggregates();
        }
        Ok(next)
    }
}

fn is_indexed_event(event: &Event) -> bool {
    let Some(event_type) = event.type_.as_str() else {
        return false;
    };
    review_fold::is_review_event(event_type)
        || event_type == EXECUTION_STARTED
        || event_type == EXECUTION_FAILED
}

fn is_active_task(task: &Task) -> bool {
    ACTIVE_TASKS
        .iter()
        .any(|state| task.state.as_str() == Some(*state))
}

fn extract_task_parent(data: &JsonValue) -> Option<LosslessString> {
    let JsonValue::Object(object) = data else {
        return None;
    };
    let JsonValue::Object(change) = object.get(&"change".into())? else {
        return None;
    };
    match change.get(&"parentID".into()) {
        Some(JsonValue::String(parent)) => Some(parent.clone()),
        _ => None,
    }
}

fn load_active_tasks(snapshot: &Snapshot) -> Result<BTreeMap<LosslessString, ActiveTask>, Error> {
    let mut active = BTreeMap::new();
    visit::<TaskTable>(snapshot, |task| {
        if is_active_task(&task) {
            active.insert(
                task.session_id.clone(),
                ActiveTask {
                    session_id: task.session_id,
                    parent_id: task.parent_id,
                    state: task.state,
                },
            );
        }
        Ok(())
    })?;
    Ok(active)
}

fn load_undelivered_notifications(
    snapshot: &Snapshot,
) -> Result<BTreeMap<LosslessString, UndeliveredNotification>, Error> {
    let prefix = tuple_key(&[KeyPart::I64(0)]);
    let mut after = None;
    let mut notifications = BTreeMap::new();
    loop {
        let page = snapshot.index_range::<NotificationTable>(
            "session_task_notification_delivery_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: after.as_ref(),
                limit: PAGE,
            },
        )?;
        let Some(last) = page.last() else {
            return Ok(notifications);
        };
        after = Some(last.cursor.clone());
        for entry in page {
            let notice = entry.record;
            notifications.insert(
                notice.id,
                UndeliveredNotification {
                    parent_id: notice.parent_id,
                    task_session_id: notice.task_session_id,
                },
            );
        }
    }
}

fn load_pending_sessions(snapshot: &Snapshot) -> Result<BTreeSet<LosslessString>, Error> {
    let mut pending = BTreeSet::new();
    visit::<PendingTable>(snapshot, |row| {
        pending.insert(row.session_id);
        Ok(())
    })?;
    Ok(pending)
}

fn has_pending_for_session(
    snapshot: &Snapshot,
    session_id: &LosslessString,
) -> Result<bool, Error> {
    let prefix = key(session_id);
    Ok(!snapshot
        .index_range::<PendingTable>(
            "session_pending_session_admitted_seq_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: None,
                limit: 1,
            },
        )?
        .is_empty())
}

fn latest_execution_marker(
    snapshot: &Snapshot,
    session_id: &LosslessString,
) -> Result<Option<ExecutionMarker>, Error> {
    let started = latest_event(snapshot, session_id, EXECUTION_STARTED)?;
    let failed = latest_event(snapshot, session_id, EXECUTION_FAILED)?;
    let newest = match (started, failed) {
        (Some(started), Some(failed)) => Some(if failed.seq > started.seq {
            failed
        } else {
            started
        }),
        (started, failed) => started.or(failed),
    };
    Ok(newest.map(|event| ExecutionMarker {
        seq: event.seq,
        created: event.created,
        id: event.id,
        failed: event.type_.as_str() == Some(EXECUTION_FAILED),
    }))
}

fn latest_event(
    snapshot: &Snapshot,
    session_id: &LosslessString,
    type_: &str,
) -> Result<Option<Event>, Error> {
    let prefix = tuple_key(&[KeyPart::String(session_id), KeyPart::String(&type_.into())]);
    Ok(snapshot
        .index_range::<EventTable>(
            "event_aggregate_type_seq_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Descending,
                after: None,
                limit: 1,
            },
        )?
        .pop()
        .map(|entry| entry.record))
}

fn visit<T: TableSpec>(
    snapshot: &Snapshot,
    mut visit: impl FnMut(T::Record) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut after: Option<Vec<u8>> = None;
    loop {
        let page = snapshot.scan::<T>(
            after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
            Bound::Unbounded,
            PAGE,
        )?;
        let Some(last) = page.last() else {
            return Ok(());
        };
        after = Some(T::primary_key(last));
        for row in page {
            visit(row)?;
        }
    }
}

fn remove_from_set_map(
    map: &mut BTreeMap<LosslessString, BTreeSet<LosslessString>>,
    bucket: &LosslessString,
    id: &LosslessString,
) {
    if let Some(set) = map.get_mut(bucket) {
        set.remove(id);
        if set.is_empty() {
            map.remove(bucket);
        }
    }
}

fn entry_matches_list_query(entry: &SessionEntry, query: &Query, pattern: Option<&[char]>) -> bool {
    let scoped = match &query.scope {
        Scope::All => true,
        Scope::Directory(directory) => entry.info.location.directory.as_lossless() == directory,
        Scope::Project(project) => entry.info.project_id.as_lossless() == project,
    };
    let workspace = query
        .workspace
        .as_ref()
        .filter(|workspace| !workspace.is_empty())
        .is_none_or(|workspace| {
            entry
                .info
                .location
                .workspace_id
                .as_ref()
                .map(|id| id.as_lossless())
                == Some(workspace)
        });
    let parent = match &query.parent {
        None => true,
        Some(Parent::Root) => entry.info.parent_id.is_none(),
        Some(Parent::Child(parent)) => entry.info.parent_id.as_ref() == Some(parent),
    };
    let visible = query.background == Background::Include || !entry.is_dots_unattributed;
    scoped
        && workspace
        && parent
        && visible
        && pattern
            .is_none_or(|pattern| like(pattern, &entry.title_text.chars().collect::<Vec<_>>()))
}

fn compare_entry(entry: &SessionEntry, time: f64, id: &str) -> Ordering {
    (entry.updated as f64)
        .partial_cmp(&time)
        .unwrap_or(Ordering::Equal)
        .then_with(|| entry.id_text.as_str().cmp(id))
}

fn lossless_text(value: &LosslessString) -> String {
    String::from_utf16_lossy(&value.code_units().collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::store::Service;
    use std::thread;
    use ycoding_schema::{ObjectEncoder, schema::Finite};
    use ycoding_store::{
        Metadata, Options, Store,
        native::{self, DatabaseKind},
        project::{Project, ProjectTable},
        session::NewEvent,
    };

    fn new_store() -> Store {
        let store = Store::disposable(
            Options::core(),
            native::catalog(DatabaseKind::Core),
            Metadata::new([41; 16], 1),
        )
        .unwrap();
        store
            .submit(|tx| {
                ProjectTable::insert(
                    tx,
                    &Project {
                        id: "prj_idx".into(),
                        worktree: "/work/idx".into(),
                        vcs: None,
                        name: Some("idx".into()),
                        icon_url: None,
                        icon_url_override: None,
                        icon_color: None,
                        time_created: 1,
                        time_updated: 1,
                        time_initialized: None,
                        sandboxes: vec![],
                        commands: None,
                    },
                )
            })
            .unwrap()
            .wait()
            .unwrap();
        store
    }

    fn create_event(id: &str, parent: Option<&str>, title: &str, created: i64) -> NewEvent {
        let mut data = ObjectEncoder::new()
            .field("sessionID", id)
            .field("projectID", "prj_idx")
            .field(
                "location",
                &ObjectEncoder::new()
                    .field("directory", "/work/idx")
                    .finish(),
            )
            .field("title", title)
            .field("created", &(created as f64));
        if let Some(parent) = parent {
            data = data.field("parentID", parent);
        }
        NewEvent {
            id: format!("evt_create_{id}_{created}").as_str().into(),
            aggregate_id: id.into(),
            created,
            type_: "session.created.2".into(),
            data: data.finish(),
        }
    }

    #[compio::test]
    async fn read_your_writes_and_shared_index_across_services() {
        let store = new_store();
        let service_a = Service::new(store.client());
        let service_b = Service::new(store.client());

        let initial = service_a.index_snapshot().unwrap();
        assert!(initial.by_id.is_empty());

        let root_id = session::Id::new("ses_idx_root").unwrap();
        let child_id = session::Id::new("ses_idx_child").unwrap();
        service_a
            .create(create_event("ses_idx_root", None, "Root Alpha", 100))
            .await
            .unwrap();
        assert_eq!(
            service_b
                .get_cached(&root_id)
                .unwrap()
                .unwrap()
                .info
                .title
                .as_str(),
            Some("Root Alpha")
        );

        service_a
            .create(create_event(
                "ses_idx_child",
                Some("ses_idx_root"),
                "Child Beta",
                200,
            ))
            .await
            .unwrap();
        assert_eq!(
            service_b.root_id_of(child_id.as_lossless()).unwrap(),
            Some(root_id.as_lossless().clone())
        );
        assert_eq!(
            service_b.children_of(root_id.as_lossless()).unwrap().len(),
            1
        );

        // Direct non-event SessionTable update must also be visible immediately.
        store
            .submit(|tx| {
                let mut row = tx
                    .get::<SessionTable>(&key(&"ses_idx_root".into()))?
                    .unwrap();
                row.title = "Root Renamed".into();
                row.time_updated = 300;
                SessionTable::put(tx, &row)
            })
            .unwrap()
            .await
            .unwrap();
        assert_eq!(
            service_b.get(&root_id).unwrap().unwrap().title.as_str(),
            Some("Root Renamed")
        );
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn indexed_pagination_and_deletion_invalidation() {
        let store = new_store();
        let service = Service::new(store.client());

        for i in 1..=25 {
            let id = format!("ses_page_{i:02}");
            let title = format!("Session {i:02}");
            service
                .create(create_event(&id, None, &title, i * 10))
                .await
                .unwrap();
        }

        let first_page = service
            .list(&Query {
                order: Order::Descending,
                limit: Some(5),
                ..Default::default()
            })
            .unwrap();
        let first_ids: Vec<_> = first_page
            .iter()
            .map(|s| s.id.as_lossless().to_utf8().unwrap())
            .collect();
        assert_eq!(
            first_ids,
            [
                "ses_page_25",
                "ses_page_24",
                "ses_page_23",
                "ses_page_22",
                "ses_page_21"
            ]
        );

        let last = first_page.last().unwrap();
        let second_page = service
            .list(&Query {
                order: Order::Descending,
                limit: Some(5),
                anchor: Some(session::ListAnchor {
                    id: last.id.clone(),
                    time: Finite::new(last.time.updated.epoch_millis() as f64).unwrap(),
                    direction: "next".into(),
                }),
                ..Default::default()
            })
            .unwrap();
        let second_ids: Vec<_> = second_page
            .iter()
            .map(|s| s.id.as_lossless().to_utf8().unwrap())
            .collect();
        assert_eq!(
            second_ids,
            [
                "ses_page_20",
                "ses_page_19",
                "ses_page_18",
                "ses_page_17",
                "ses_page_16"
            ]
        );

        let prev_anchor = second_page.first().unwrap();
        let back_page = service
            .list(&Query {
                order: Order::Descending,
                limit: Some(5),
                anchor: Some(session::ListAnchor {
                    id: prev_anchor.id.clone(),
                    time: Finite::new(prev_anchor.time.updated.epoch_millis() as f64).unwrap(),
                    direction: "previous".into(),
                }),
                ..Default::default()
            })
            .unwrap();
        let back_ids: Vec<_> = back_page
            .iter()
            .map(|s| s.id.as_lossless().to_utf8().unwrap())
            .collect();
        assert_eq!(back_ids, first_ids);

        // Open a review on ses_page_25, verify open_review_roots, then delete and verify invalidation.
        service
            .publish(NewEvent {
                id: "evt_rvw_del_1".into(),
                aggregate_id: "ses_page_25".into(),
                created: 500,
                type_: "session.review.deferred.1".into(),
                data: ycoding_schema::parse_json(
                    r#"{"sessionID":"ses_page_25","itemID":"rvw_del_1","kind":"question","reason":"defer_entry","origin":{"requestID":"frm_del"},"payload":{"type":"form","title":"Plan","fields":[{"key":"plan","type":"string","required":true}]}}"#,
                )
                .unwrap(),
            })
            .await
            .unwrap();
        assert!(
            service
                .index_snapshot()
                .unwrap()
                .open_review_roots()
                .contains(&"ses_page_25".into())
        );

        service
            .remove(&session::Id::new("ses_page_25").unwrap())
            .await
            .unwrap();
        let after_delete = service.index_snapshot().unwrap();
        assert!(after_delete.get(&"ses_page_25".into()).is_none());
        assert!(after_delete.root_id_of(&"ses_page_25".into()).is_none());
        assert!(
            !after_delete
                .open_review_roots()
                .contains(&"ses_page_25".into())
        );
        assert!(after_delete.open_reviews_all_unarchived().is_empty());
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn concurrent_lock_free_readers_observe_consistent_snapshots() {
        let store = new_store();
        let service = Service::new(store.client());
        service
            .create(create_event("ses_conc_0", None, "Seed", 10))
            .await
            .unwrap();
        let _ = service.index_snapshot().unwrap();

        let readers: Vec<_> = (0..4)
            .map(|_| {
                let service = service.clone();
                thread::spawn(move || {
                    for _ in 0..64 {
                        let snap = service.index_snapshot().unwrap();
                        assert_eq!(snap.by_id.len(), snap.by_updated.len());
                        assert_eq!(snap.by_id.len(), snap.by_pinned.len());
                        assert_eq!(snap.by_id.len(), snap.by_active_time.len());
                    }
                })
            })
            .collect();

        for i in 1..=16 {
            let id = format!("ses_conc_{i}");
            service
                .create(create_event(&id, None, &id, 10 + i))
                .await
                .unwrap();
        }

        for reader in readers {
            reader.join().unwrap();
        }
        assert_eq!(service.index_snapshot().unwrap().by_id.len(), 17);
        store.shutdown().unwrap();
    }
}
