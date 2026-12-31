use super::{
    completion::{ACTIVE_TASKS, COMPLETED, goal_active},
    cow_btree::{CowBTreeMap, CowBTreeSet},
    info, key,
    list::{Background, LikePattern, Order, Parent, Query, Scope},
    review_fold::{self, Folded},
    store::projection::journal,
};
use crate::coordination::runtime::Boards;
use crate::skip;
use arc_swap::ArcSwapOption;
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, VecDeque},
    ops::Bound,
    sync::{
        Arc, Mutex, OnceLock, PoisonError, Weak,
        atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering as AtomicOrdering},
    },
};
use ycoding_schema::{LosslessString, session, session_review};
use ycoding_store::{
    Client, Error, IndexOrder, IndexQuery, KeyPart, Snapshot, TableSpec, WeakClient,
    project::{DirectoryTable, ProjectTable},
    resources::{ExternalInvocation, ExternalInvocationTable, Shell, ShellTable},
    session::{
        Event, EventTable, NotificationTable, PendingTable, Session, SessionTable, Task, TaskTable,
    },
    tuple_key,
};

const PAGE: usize = 128;
const SESSION_INDEX_CONSUMER: &str = "session_index";
const SESSION_INDEX_SCHEMA_VERSION: u32 = 1;
const EXECUTION_STARTED: &str = "session.execution.started.1";
const EXECUTION_FAILED: &str = "session.execution.failed.1";
const RESTART_LOST_PREFIX: &str = "evt_task_restart_lost_";
const PROJECTED_TABLES: [&str; 8] = [
    ProjectTable::NAME,
    DirectoryTable::NAME,
    SessionTable::NAME,
    TaskTable::NAME,
    PendingTable::NAME,
    NotificationTable::NAME,
    ShellTable::NAME,
    ExternalInvocationTable::NAME,
];
/// Past this many recorded keys and events, recovery rebuilds again instead
/// of re-applying the backlog.
const BACKLOG_LIMIT: usize = 4_096;
const CATCH_UP_ROUNDS: usize = 8;

/// `Error::Domain` kind for reads that hit a Session index whose projection is
/// behind committed state and is being rebuilt.
pub const PROJECTION_RECOVERING: &str = "projection_recovering";

const STAGE: &str = "session index";

pub fn recovering() -> Error {
    Error::Domain {
        kind: PROJECTION_RECOVERING,
        message: "The Session index is recovering. Retry shortly.",
    }
}

pub fn is_recovering(error: &Error) -> bool {
    matches!(error, Error::Domain { kind, .. } if *kind == PROJECTION_RECOVERING)
}

const RECOVERY_STALL_LIMIT: std::time::Duration = std::time::Duration::from_secs(60);
pub(crate) const RECOVERY_POLL: std::time::Duration = std::time::Duration::from_millis(50);

pub(crate) struct RecoveryWait {
    progress: u64,
    moved: std::time::Instant,
}

impl RecoveryWait {
    pub(crate) fn new() -> Self {
        Self {
            progress: journal::progress(),
            moved: std::time::Instant::now(),
        }
    }

    pub(crate) fn progressing(&mut self) -> bool {
        let progress = journal::progress();
        if progress != self.progress {
            self.progress = progress;
            self.moved = std::time::Instant::now();
        }
        self.moved.elapsed() < RECOVERY_STALL_LIMIT
    }
}

pub(crate) async fn once_recovered<T>(
    mut read: impl FnMut() -> Result<T, Error>,
) -> Result<T, Error> {
    let mut wait = RecoveryWait::new();
    loop {
        match read() {
            Err(error) if is_recovering(&error) && wait.progressing() => {
                crate::exec::sleep(RECOVERY_POLL).await;
            }
            result => return result,
        }
    }
}

fn cause(error: &Error) -> &'static str {
    match error {
        Error::SnapshotLimit => "snapshot_limit",
        Error::Closed => "closed",
        Error::Record(_) => "record",
        Error::Storage(_) | Error::Io(_) => "storage",
        Error::Rejected(_) => "rejected",
        _ => "other",
    }
}

#[derive(Debug, PartialEq, Eq)]
struct SessionKeyInner {
    id: LosslessString,
    text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionKey(Arc<SessionKeyInner>);

impl SessionKey {
    pub fn new(id: LosslessString, text: String) -> Self {
        Self(Arc::new(SessionKeyInner { id, text }))
    }

    pub fn id(&self) -> &LosslessString {
        &self.0.id
    }

    pub fn text(&self) -> &str {
        &self.0.text
    }
}

impl Ord for SessionKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0
            .text
            .cmp(&other.0.text)
            .then_with(|| self.0.id.cmp(&other.0.id))
    }
}

impl PartialOrd for SessionKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdatedKey {
    pub updated: i64,
    pub key: SessionKey,
}

impl UpdatedKey {
    pub fn new(updated: i64, key: SessionKey) -> Self {
        Self { updated, key }
    }

    pub fn lower_bound(updated: i64, id_text: &str) -> Self {
        Self {
            updated,
            key: SessionKey::new(LosslessString::default(), id_text.to_owned()),
        }
    }

    pub fn id(&self) -> &LosslessString {
        self.key.id()
    }

    pub fn id_text(&self) -> &str {
        self.key.text()
    }
}

impl Ord for UpdatedKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.updated
            .cmp(&other.updated)
            .then_with(|| self.key.cmp(&other.key))
    }
}

impl PartialOrd for UpdatedKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinnedKey {
    pub bucket: u8,
    pub pinned: i64,
    pub updated: i64,
    pub key: SessionKey,
}

impl PinnedKey {
    pub fn new(pinned: Option<i64>, updated: i64, key: SessionKey) -> Self {
        match pinned {
            Some(pinned) => Self {
                bucket: 0,
                pinned,
                updated,
                key,
            },
            None => Self {
                bucket: 1,
                pinned: 0,
                updated,
                key,
            },
        }
    }

    pub fn bound(pinned: Option<i64>, updated: i64, id_text: &str) -> Self {
        Self::new(
            pinned,
            updated,
            SessionKey::new(LosslessString::default(), id_text.to_owned()),
        )
    }

    pub fn id(&self) -> &LosslessString {
        self.key.id()
    }

    pub fn id_text(&self) -> &str {
        self.key.text()
    }
}

impl Ord for PinnedKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.bucket
            .cmp(&other.bucket)
            .then_with(|| self.pinned.cmp(&other.pinned))
            .then_with(|| other.updated.cmp(&self.updated))
            .then_with(|| other.key.text().cmp(self.key.text()))
            .then_with(|| self.key.id().cmp(other.key.id()))
    }
}

impl PartialOrd for PinnedKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveTimeKey {
    pub active: i64,
    pub key: SessionKey,
}

impl ActiveTimeKey {
    pub fn new(active: i64, key: SessionKey) -> Self {
        Self { active, key }
    }

    pub fn bound(active: i64, id_text: &str) -> Self {
        Self {
            active,
            key: SessionKey::new(LosslessString::default(), id_text.to_owned()),
        }
    }

    pub fn id(&self) -> &LosslessString {
        self.key.id()
    }

    pub fn id_text(&self) -> &str {
        self.key.text()
    }
}

impl Ord for ActiveTimeKey {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .active
            .cmp(&self.active)
            .then_with(|| self.key.cmp(&other.key))
    }
}

impl PartialOrd for ActiveTimeKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Debug)]
pub struct SessionEntry {
    pub info: session::Info,
    pub key: SessionKey,
    pub id_text: String,
    pub goal_active: bool,
    pub normalized_directory: Option<LosslessString>,
    pub fork_source: Option<LosslessString>,
    pub title_text: String,
    pub title_lower: String,
    pub agent_lower: String,
    pub model_search_lower: Option<String>,
    pub updated: i64,
    pub active: i64,
    pub pinned: Option<i64>,
    pub archived: bool,
    pub removed: Option<i64>,
    pub is_dots_unattributed: bool,
}

impl SessionEntry {
    fn from_row(row: &Session) -> Result<Self, Error> {
        let info = info::from_row(row)?;
        let id_text = lossless_text(info.id.as_lossless());
        let key = SessionKey::new(info.id.as_lossless().clone(), id_text.clone());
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
        let removed = row.time_removed;
        let is_dots_unattributed = info.origin == Some(session::Origin::DotsUnattributed);
        let normalized_directory =
            ycoding_store::workspace_view::normalize(info.location.directory.as_lossless());
        let fork_source = row.fork_session_id.clone();
        Ok(Self {
            info,
            key,
            id_text,
            goal_active: goal_active(row.autonomy.as_ref()),
            normalized_directory,
            fork_source,
            title_text,
            title_lower,
            agent_lower,
            model_search_lower,
            updated,
            active,
            pinned,
            archived,
            removed,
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

    pub fn updated_key(&self) -> UpdatedKey {
        UpdatedKey::new(self.updated, self.key.clone())
    }

    pub fn pinned_key(&self) -> PinnedKey {
        PinnedKey::new(self.pinned, self.updated, self.key.clone())
    }

    pub fn active_time_key(&self) -> ActiveTimeKey {
        ActiveTimeKey::new(self.active, self.key.clone())
    }

    fn same_content(&self, other: &Self) -> bool {
        self.info == other.info
            && self.goal_active == other.goal_active
            && self.updated == other.updated
            && self.active == other.active
            && self.pinned == other.pinned
            && self.archived == other.archived
            && self.removed == other.removed
            && self.is_dots_unattributed == other.is_dots_unattributed
            && self.normalized_directory == other.normalized_directory
            && self.fork_source == other.fork_source
    }

    fn order_keys_differ(&self, other: &Self) -> bool {
        self.updated != other.updated
            || self.active != other.active
            || self.pinned != other.pinned
            || self.info.project_id != other.info.project_id
            || self.info.location != other.info.location
            || self.normalized_directory != other.normalized_directory
            || self.info.parent_id != other.info.parent_id
    }

    fn active_order_differs(&self, other: &Self) -> bool {
        self.updated != other.updated
            || self.active != other.active
            || self.pinned != other.pinned
            || self.archived != other.archived
            || self.removed != other.removed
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
    pub revision: i64,
}

#[derive(Clone, Debug)]
struct SessionReviews {
    items: BTreeMap<session_review::Id, Folded>,
    last_seq: i64,
    open_count: usize,
}

impl SessionReviews {
    fn from_items(mut items: BTreeMap<session_review::Id, Folded>, last_seq: i64) -> Self {
        items.retain(|_, item| {
            item.is_open()
                || item.is_stopped_recovery()
                || (item.withdrawn.is_none()
                    && matches!(
                        item.deferral.kind,
                        session_review::Kind::SubagentQuestion | session_review::Kind::Recovery
                    ))
        });
        let open_count = items.values().filter(|item| item.is_open()).count();
        Self {
            items,
            last_seq,
            open_count,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ExecutionMarker {
    seq: i64,
    created: i64,
    id: LosslessString,
    failed: bool,
    last_started_seq: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LostShellRecord {
    session_id: LosslessString,
    start_seq: i64,
    task_terminal: bool,
}

#[derive(Clone, Default)]
pub struct SessionsPartition {
    pub by_id: CowBTreeMap<LosslessString, Arc<SessionEntry>>,
    pub root_by_id: CowBTreeMap<LosslessString, LosslessString>,
    pub children_by_parent: CowBTreeMap<LosslessString, CowBTreeSet<LosslessString>>,
    pub forks_by_source: CowBTreeMap<LosslessString, CowBTreeSet<LosslessString>>,
    pub roots: CowBTreeSet<LosslessString>,
}

impl SessionsPartition {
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

    fn rebuild_all_roots(&mut self) {
        self.root_by_id.clear();
        let ids: Vec<LosslessString> = self.by_id.keys().cloned().collect();
        for id in ids {
            if let Some(root) = self.resolve_root(&id) {
                self.root_by_id.insert(id, root);
            }
        }
    }

    fn recompute_roots_for_subtree(
        &mut self,
        seeds: impl IntoIterator<Item = LosslessString>,
    ) -> Vec<(
        LosslessString,
        Option<LosslessString>,
        Option<LosslessString>,
    )> {
        let mut queue = VecDeque::new();
        let mut visited = BTreeSet::new();
        let mut changed = Vec::new();
        for seed in seeds {
            if visited.insert(seed.clone()) {
                queue.push_back(seed);
            }
        }
        while let Some(id) = queue.pop_front() {
            if let Some(children) = self.children_by_parent.get(&id) {
                for child in children {
                    if visited.insert(child.clone()) {
                        queue.push_back(child.clone());
                    }
                }
            }
            let old_root = self.root_by_id.get(&id).cloned();
            let new_root = self.resolve_root(&id);
            if old_root != new_root {
                match &new_root {
                    Some(root) => {
                        self.root_by_id.insert(id.clone(), root.clone());
                    }
                    None => {
                        self.root_by_id.remove(&id);
                    }
                }
                changed.push((id, old_root, new_root));
            }
        }
        changed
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
}

#[derive(Clone, Default)]
pub struct ScopeOrders {
    pub by_updated: CowBTreeSet<UpdatedKey>,
    pub by_pinned: CowBTreeSet<PinnedKey>,
    pub by_active_time: CowBTreeSet<ActiveTimeKey>,
}

impl ScopeOrders {
    pub fn len(&self) -> usize {
        self.by_updated.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_updated.is_empty()
    }

    fn insert(&mut self, entry: &SessionEntry) {
        self.by_updated.insert(entry.updated_key());
        if entry.pinned.is_some() {
            self.by_pinned.insert(entry.pinned_key());
        }
        self.by_active_time.insert(entry.active_time_key());
    }

    fn remove(&mut self, entry: &SessionEntry) {
        self.by_updated.remove(&entry.updated_key());
        if entry.pinned.is_some() {
            self.by_pinned.remove(&entry.pinned_key());
        }
        self.by_active_time.remove(&entry.active_time_key());
    }
}

#[derive(Clone, Default)]
pub struct OrdersPartition {
    pub global: ScopeOrders,
    pub by_project: CowBTreeMap<LosslessString, ScopeOrders>,
    pub by_directory: CowBTreeMap<LosslessString, ScopeOrders>,
    pub by_normalized_directory: CowBTreeMap<LosslessString, ScopeOrders>,
    divergent_normalized: CowBTreeMap<LosslessString, usize>,
    pub by_workspace: CowBTreeMap<LosslessString, ScopeOrders>,
    pub by_parent: CowBTreeMap<Option<LosslessString>, ScopeOrders>,
}

impl OrdersPartition {
    pub fn scope_orders_for_normalized_directory(
        &self,
        directory: &LosslessString,
    ) -> Option<&ScopeOrders> {
        if let Some(orders) = self.by_normalized_directory.get(directory) {
            return Some(orders);
        }
        let canonical = ycoding_store::workspace_view::normalize(directory)?;
        if &canonical != directory {
            return None;
        }
        self.by_directory.get(directory)
    }

    fn insert(&mut self, entry: &SessionEntry) {
        self.global.insert(entry);
        insert_scope_order(
            &mut self.by_project,
            entry.info.project_id.as_lossless().clone(),
            entry,
        );
        insert_scope_order(
            &mut self.by_directory,
            entry.info.location.directory.as_lossless().clone(),
            entry,
        );
        if let Some(normalized) = &entry.normalized_directory {
            let raw = entry.info.location.directory.as_lossless();
            if raw != normalized {
                let count = self
                    .divergent_normalized
                    .get(normalized)
                    .copied()
                    .unwrap_or(0);
                if count == 0
                    && let Some(existing) = self.by_directory.get(normalized).cloned()
                {
                    self.by_normalized_directory
                        .insert(normalized.clone(), existing);
                }
                self.divergent_normalized
                    .insert(normalized.clone(), count + 1);
                insert_scope_order(&mut self.by_normalized_directory, normalized.clone(), entry);
            } else if self.by_normalized_directory.contains_key(normalized) {
                insert_scope_order(&mut self.by_normalized_directory, normalized.clone(), entry);
            }
        }
        if let Some(workspace) = &entry.info.location.workspace_id {
            insert_scope_order(
                &mut self.by_workspace,
                workspace.as_lossless().clone(),
                entry,
            );
        }
        let parent_key = entry
            .info
            .parent_id
            .as_ref()
            .map(|parent| parent.as_lossless().clone());
        insert_scope_order(&mut self.by_parent, parent_key, entry);
    }

    fn remove(&mut self, entry: &SessionEntry) {
        self.global.remove(entry);
        remove_scope_order(
            &mut self.by_project,
            entry.info.project_id.as_lossless(),
            entry,
        );
        remove_scope_order(
            &mut self.by_directory,
            entry.info.location.directory.as_lossless(),
            entry,
        );
        if let Some(normalized) = &entry.normalized_directory {
            let raw = entry.info.location.directory.as_lossless();
            if raw != normalized {
                remove_scope_order(&mut self.by_normalized_directory, normalized, entry);
                let next_count = self
                    .divergent_normalized
                    .get(normalized)
                    .copied()
                    .unwrap_or(0)
                    .saturating_sub(1);
                if next_count == 0 {
                    self.divergent_normalized.remove(normalized);
                    self.by_normalized_directory.remove(normalized);
                } else {
                    self.divergent_normalized
                        .insert(normalized.clone(), next_count);
                }
            } else if self.by_normalized_directory.contains_key(normalized) {
                remove_scope_order(&mut self.by_normalized_directory, normalized, entry);
            }
        }
        if let Some(workspace) = &entry.info.location.workspace_id {
            remove_scope_order(&mut self.by_workspace, workspace.as_lossless(), entry);
        }
        let parent_key = entry
            .info
            .parent_id
            .as_ref()
            .map(|parent| parent.as_lossless().clone());
        remove_scope_order(&mut self.by_parent, &parent_key, entry);
    }
}

pub(super) use ycoding_store::session::collection::PendingKind;

#[derive(Clone, Default)]
struct PendingInputs {
    ids: CowBTreeMap<LosslessString, PendingKind>,
    compactions: usize,
    deliverable: usize,
}

impl PendingInputs {
    fn remove(&mut self, id: &LosslessString) {
        match self.ids.remove(id) {
            Some(PendingKind::Compaction) => self.compactions -= 1,
            Some(PendingKind::Deliverable) => self.deliverable -= 1,
            _ => {}
        }
    }
}

#[derive(Clone, Default)]
struct ResourceIndex {
    owners: CowBTreeMap<LosslessString, LosslessString>,
    by_session: CowBTreeMap<LosslessString, CowBTreeSet<LosslessString>>,
}

impl ResourceIndex {
    fn update(&mut self, id: LosslessString, owner: Option<LosslessString>) {
        if self.owners.get(&id) == owner.as_ref() {
            return;
        }
        if let Some(previous) = self.owners.remove(&id) {
            remove_from_cow_set_map(&mut self.by_session, &previous, &id);
        }
        if let Some(session) = owner {
            self.owners.insert(id.clone(), session.clone());
            insert_into_cow_set_map(&mut self.by_session, session, id);
        }
    }
}

#[derive(Clone, Default)]
pub struct StatusPartition {
    pub active_goal_sessions: CowBTreeSet<LosslessString>,
    pub pending_sessions: CowBTreeSet<LosslessString>,
    pub active_tasks: CowBTreeMap<LosslessString, ActiveTask>,
    pub undelivered_notifications: CowBTreeMap<LosslessString, UndeliveredNotification>,
    pub failed_roots: CowBTreeSet<LosslessString>,
    pub lost_shells: CowBTreeMap<LosslessString, LosslessString>,
    pub lost_notifications: CowBTreeMap<LosslessString, LosslessString>,
    pub(super) losses_by_parent: CowBTreeMap<LosslessString, CowBTreeSet<LosslessString>>,
    pub lost_sessions: CowBTreeSet<LosslessString>,
    pub durable_owed: CowBTreeSet<LosslessString>,
    pub durable_running: CowBTreeSet<LosslessString>,
    pub durable_waiting: CowBTreeSet<LosslessString>,
    execution_markers: CowBTreeMap<LosslessString, ExecutionMarker>,
    pub(super) pending_by_id: CowBTreeMap<LosslessString, LosslessString>,
    pending_inputs: CowBTreeMap<LosslessString, PendingInputs>,
    lost_shell_records: CowBTreeMap<LosslessString, LostShellRecord>,
    lost_shells_by_session: CowBTreeMap<LosslessString, CowBTreeSet<LosslessString>>,
    owned_shells: ResourceIndex,
    external_work: ResourceIndex,
    undelivered_by_task: CowBTreeMap<LosslessString, CowBTreeSet<LosslessString>>,
    incomplete_ownership: bool,
}

impl StatusPartition {
    fn track_invocation(&mut self, row: ExternalInvocation) {
        let held = matches!(
            row.state.as_str(),
            Some("admitted" | "dispatched" | "outcome_unknown")
        );
        self.external_work
            .update(row.id, row.target_session_id.filter(|_| held));
    }

    fn notify(&mut self, id: LosslessString, notification: UndeliveredNotification) {
        self.forget_notification(&id);
        insert_into_cow_set_map(
            &mut self.undelivered_by_task,
            notification.task_session_id.clone(),
            id.clone(),
        );
        self.undelivered_notifications.insert(id, notification);
    }

    fn forget_notification(&mut self, id: &LosslessString) {
        if let Some(previous) = self.undelivered_notifications.remove(id) {
            remove_from_cow_set_map(&mut self.undelivered_by_task, &previous.task_session_id, id);
        }
    }

    pub(super) fn has_notification_hold(&self, id: &LosslessString) -> bool {
        self.undelivered_by_task.contains_key(id)
    }

    pub(super) fn has_owned_work(&self, id: &LosslessString) -> bool {
        self.incomplete_ownership
            || self.owned_shells.by_session.contains_key(id)
            || self.external_work.by_session.contains_key(id)
    }

    fn has_any_durable_sources(&self) -> bool {
        !self.active_tasks.is_empty()
            || !self.undelivered_notifications.is_empty()
            || !self.active_goal_sessions.is_empty()
            || !self.pending_sessions.is_empty()
    }

    pub(super) fn pending_kind(&self, id: &LosslessString) -> Option<PendingKind> {
        let inputs = self.pending_inputs.get(id)?;
        Some(if inputs.compactions > 0 {
            PendingKind::Compaction
        } else if inputs.deliverable > 0 {
            PendingKind::Deliverable
        } else {
            PendingKind::Other
        })
    }

    fn insert_pending(&mut self, row: ycoding_store::session::Pending) {
        let kind = PendingKind::of(&row);
        let pending_id = row.id;
        let session_id = row.session_id;
        if let Some(old_sid) = self
            .pending_by_id
            .insert(pending_id.clone(), session_id.clone())
            && old_sid != session_id
        {
            self.remove_pending_from_session(&old_sid, &pending_id);
        }
        if !self.pending_inputs.contains_key(&session_id) {
            self.pending_inputs
                .insert(session_id.clone(), PendingInputs::default());
        }
        let inputs = self
            .pending_inputs
            .get_mut(&session_id)
            .expect("pending owner");
        inputs.remove(&pending_id);
        match kind {
            PendingKind::Compaction => inputs.compactions += 1,
            PendingKind::Deliverable => inputs.deliverable += 1,
            PendingKind::Other => {}
        }
        inputs.ids.insert(pending_id, kind);
        self.pending_sessions.insert(session_id);
    }

    fn remove_pending(&mut self, pending_id: &LosslessString) -> bool {
        let Some(sid) = self.pending_by_id.remove(pending_id) else {
            return false;
        };
        self.remove_pending_from_session(&sid, pending_id);
        true
    }

    fn remove_pending_from_session(&mut self, sid: &LosslessString, pending_id: &LosslessString) {
        let empty = if let Some(inputs) = self.pending_inputs.get_mut(sid) {
            inputs.remove(pending_id);
            inputs.ids.is_empty()
        } else {
            false
        };
        if empty {
            self.pending_inputs.remove(sid);
            self.pending_sessions.remove(sid);
        }
    }

    fn remove_all_pending_for_session(&mut self, sid: &LosslessString) -> bool {
        let Some(inputs) = self.pending_inputs.remove(sid) else {
            return self.pending_sessions.remove(sid);
        };
        for pending_id in inputs.ids.keys() {
            self.pending_by_id.remove(pending_id);
        }
        self.pending_sessions.remove(sid);
        true
    }

    fn recompute_durable_outstanding(&mut self, sessions: &SessionsPartition) {
        self.durable_owed.clear();
        self.durable_running.clear();
        self.durable_waiting.clear();

        if !self.has_any_durable_sources() {
            return;
        }

        let mut owed_seeds = Vec::new();
        let mut running_seeds = Vec::new();
        let mut waiting_seeds = Vec::new();

        for task in self.active_tasks.values() {
            owed_seeds.push(task.session_id.clone());
            if task.state.as_str() == Some("waiting") {
                waiting_seeds.push(task.session_id.clone());
            }
            if matches!(
                task.state.as_str(),
                Some("starting" | "running" | "cancelling")
            ) {
                running_seeds.push(task.session_id.clone());
            }
        }
        for notice in self.undelivered_notifications.values() {
            owed_seeds.push(notice.parent_id.clone());
        }
        for sid in &self.active_goal_sessions {
            owed_seeds.push(sid.clone());
        }
        for sid in &self.pending_sessions {
            owed_seeds.push(sid.clone());
        }

        for seed in owed_seeds {
            insert_ancestors_cow(sessions, seed, &mut self.durable_owed);
        }
        for seed in running_seeds {
            insert_ancestors_cow(sessions, seed, &mut self.durable_running);
        }
        for seed in waiting_seeds {
            insert_ancestors_cow(sessions, seed, &mut self.durable_waiting);
        }
    }

    fn recompute_failed_root(&mut self, sessions: &SessionsPartition, root_id: &LosslessString) {
        if !sessions.by_id.contains_key(root_id) {
            self.failed_roots.remove(root_id);
            return;
        }
        let members = sessions.family_members(root_id);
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

    fn rebuild_all_failed_roots(&mut self, sessions: &SessionsPartition) {
        self.failed_roots.clear();
        let mut latest_by_root: BTreeMap<LosslessString, ExecutionMarker> = BTreeMap::new();
        for (session_id, marker) in &self.execution_markers {
            let Some(root) = sessions.root_by_id.get(session_id) else {
                continue;
            };
            latest_by_root
                .entry(root.clone())
                .and_modify(|current| {
                    if (marker.created, &marker.id) > (current.created, &current.id) {
                        *current = marker.clone();
                    }
                })
                .or_insert_with(|| marker.clone());
        }
        for (root, marker) in latest_by_root {
            if marker.failed {
                self.failed_roots.insert(root);
            }
        }
    }

    fn upsert_lost_shell_record(&mut self, shell_id: LosslessString, record: LostShellRecord) {
        if let Some(old) = self.lost_shell_records.get(&shell_id).cloned()
            && old.session_id != record.session_id
        {
            remove_from_cow_set_map(&mut self.lost_shells_by_session, &old.session_id, &shell_id);
        }
        let sid = record.session_id.clone();
        self.lost_shell_records.insert(shell_id.clone(), record);
        insert_into_cow_set_map(&mut self.lost_shells_by_session, sid, shell_id);
    }

    fn remove_lost_shell_record(&mut self, shell_id: &LosslessString) -> bool {
        let Some(old) = self.lost_shell_records.remove(shell_id) else {
            return false;
        };
        remove_from_cow_set_map(&mut self.lost_shells_by_session, &old.session_id, shell_id);
        self.lost_shells.remove(shell_id);
        true
    }

    fn reevaluate_lost_shells_for_session(
        &mut self,
        sessions: &SessionsPartition,
        sid: &LosslessString,
    ) -> bool {
        let Some(shell_ids) = self.lost_shells_by_session.get(sid) else {
            return false;
        };
        let shell_ids: Vec<LosslessString> = shell_ids.iter().cloned().collect();
        let exists = sessions.by_id.contains_key(sid);
        let last_started = self
            .execution_markers
            .get(sid)
            .map_or(-1, |marker| marker.last_started_seq);
        let mut changed = false;
        for shell_id in shell_ids {
            let active = self
                .lost_shell_records
                .get(&shell_id)
                .is_some_and(|rec| exists && !rec.task_terminal && last_started <= rec.start_seq);
            if active {
                if self.lost_shells.get(&shell_id) != Some(sid) {
                    self.lost_shells.insert(shell_id, sid.clone());
                    changed = true;
                }
            } else if self.lost_shells.remove(&shell_id).is_some() {
                changed = true;
            }
        }
        changed
    }

    fn recompute_lost_sessions(&mut self) {
        self.lost_sessions.clear();
        let shell_sids: Vec<LosslessString> = self.lost_shells.values().cloned().collect();
        for sid in shell_sids {
            self.lost_sessions.insert(sid);
        }
        self.losses_by_parent.clear();
        for (notice, sid) in &self.lost_notifications {
            self.lost_sessions.insert(sid.clone());
            insert_into_cow_set_map(&mut self.losses_by_parent, sid.clone(), notice.clone());
        }
    }
}

#[derive(Clone, Default)]
pub struct ReviewsPartition {
    reviews_by_session: CowBTreeMap<LosslessString, Arc<SessionReviews>>,
    roots_with_any_open_reviews: CowBTreeSet<LosslessString>,
    pub roots_with_open_reviews: CowBTreeSet<LosslessString>,
    pub open_reviews_unarchived: CowBTreeMap<session_review::Id, Arc<Folded>>,
    pub open_reviews_by_root:
        CowBTreeMap<LosslessString, CowBTreeMap<session_review::Id, Arc<Folded>>>,
}

impl ReviewsPartition {
    pub(super) fn retirement_blocked(&self, id: &LosslessString, latest: i64) -> bool {
        match self.reviews_by_session.get(id) {
            None => latest != -1,
            Some(reviews) => {
                reviews.last_seq != latest
                    || reviews.open_count != 0
                    || reviews.items.values().any(Folded::is_stopped_recovery)
            }
        }
    }

    fn items(&self, id: &LosslessString) -> impl DoubleEndedIterator<Item = &Folded> + Clone {
        self.reviews_by_session
            .get(id)
            .into_iter()
            .flat_map(|reviews| reviews.items.values())
    }

    fn insert_open_item_for_root(
        &mut self,
        root: &LosslessString,
        item_id: session_review::Id,
        item: Arc<Folded>,
    ) {
        if let Some(bucket) = self.open_reviews_by_root.get_mut(root) {
            bucket.insert(item_id, item);
        } else {
            let mut bucket = CowBTreeMap::new();
            bucket.insert(item_id, item);
            self.open_reviews_by_root.insert(root.clone(), bucket);
        }
        self.roots_with_open_reviews.insert(root.clone());
    }

    fn remove_open_item_from_root(&mut self, root: &LosslessString, item_id: &session_review::Id) {
        let empty = if let Some(bucket) = self.open_reviews_by_root.get_mut(root) {
            bucket.remove(item_id);
            bucket.is_empty()
        } else {
            return;
        };
        if empty {
            self.open_reviews_by_root.remove(root);
            self.roots_with_open_reviews.remove(root);
        }
    }

    fn recompute_root_any_open(&mut self, sessions: &SessionsPartition, root_id: &LosslessString) {
        if !sessions.by_id.contains_key(root_id) {
            self.roots_with_any_open_reviews.remove(root_id);
            return;
        }
        if self.roots_with_open_reviews.contains(root_id) {
            self.roots_with_any_open_reviews.insert(root_id.clone());
            return;
        }
        let has_open = sessions.family_members(root_id).iter().any(|member| {
            self.reviews_by_session
                .get(member)
                .is_some_and(|reviews| reviews.open_count > 0)
        });
        if has_open {
            self.roots_with_any_open_reviews.insert(root_id.clone());
        } else {
            self.roots_with_any_open_reviews.remove(root_id);
        }
    }

    fn sync_session(
        &mut self,
        sessions: &SessionsPartition,
        sid: &LosslessString,
        old_root: Option<&LosslessString>,
        old_reviews: Option<&SessionReviews>,
    ) {
        if let Some(old) = old_reviews {
            for (item_id, item) in &old.items {
                if item.is_open() {
                    self.open_reviews_unarchived.remove(item_id);
                    if let Some(root) = old_root {
                        self.remove_open_item_from_root(root, item_id);
                    }
                }
            }
        }

        let new_reviews = self.reviews_by_session.get(sid).cloned();
        let new_root = sessions.root_by_id.get(sid).cloned();
        if let (Some(reviews), Some(entry)) = (&new_reviews, sessions.by_id.get(sid))
            && !entry.archived
        {
            for (item_id, item) in &reviews.items {
                if item.is_open() {
                    let arc_item = Arc::new(item.clone());
                    self.open_reviews_unarchived
                        .insert(item_id.clone(), Arc::clone(&arc_item));
                    if let Some(root) = &new_root {
                        self.insert_open_item_for_root(root, item_id.clone(), arc_item);
                    }
                }
            }
        }

        if let Some(root) = old_root {
            self.recompute_root_any_open(sessions, root);
        }
        if let Some(root) = &new_root
            && old_root != Some(root)
        {
            self.recompute_root_any_open(sessions, root);
        }
    }

    fn rebuild_aggregates(&mut self, sessions: &SessionsPartition) {
        self.roots_with_open_reviews.clear();
        self.roots_with_any_open_reviews.clear();
        self.open_reviews_unarchived.clear();
        self.open_reviews_by_root.clear();

        let entries: Vec<(LosslessString, Arc<SessionReviews>)> = self
            .reviews_by_session
            .iter()
            .map(|(k, v)| (k.clone(), Arc::clone(v)))
            .collect();
        for (session_id, reviews) in entries {
            if reviews.open_count == 0 {
                continue;
            }
            let root = sessions.root_by_id.get(&session_id).cloned();
            if let Some(root) = &root {
                self.roots_with_any_open_reviews.insert(root.clone());
            }
            if sessions
                .by_id
                .get(&session_id)
                .is_none_or(|entry| entry.archived)
            {
                continue;
            }
            for (item_id, item) in &reviews.items {
                if item.is_open() {
                    let arc_item = Arc::new(item.clone());
                    self.open_reviews_unarchived
                        .insert(item_id.clone(), Arc::clone(&arc_item));
                    if let Some(root) = &root {
                        self.insert_open_item_for_root(root, item_id.clone(), arc_item);
                    }
                }
            }
        }
    }
}

#[derive(Clone, Default)]
pub struct ScopedRevisions {
    pub project_active_revision: CowBTreeMap<LosslessString, u64>,
    pub directory_active_revision: CowBTreeMap<LosslessString, u64>,
    pub normalized_directory_active_revision: CowBTreeMap<LosslessString, u64>,
}

/// Process-local work that no durable row records. Producers publish their
/// current Session sets through [`super::activity::Source`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Live {
    /// Running work: an active drain or a live shell. Running work is also owed.
    Running,
    /// Owed work that is not running, such as an undelivered shell notice.
    Owed,
    /// A pending permission, question, guardrail or Form request.
    Waiting,
    Permission,
    Question,
}

#[derive(Default)]
struct LiveSources {
    generation: u64,
    sets: BTreeMap<(Live, u64), BTreeSet<LosslessString>>,
}

impl LiveSources {
    fn replace(&mut self, kind: Live, source: u64, sessions: BTreeSet<LosslessString>) -> bool {
        let key = (kind, source);
        let changed = if sessions.is_empty() {
            self.sets.remove(&key).is_some()
        } else if self.sets.get(&key) == Some(&sessions) {
            false
        } else {
            self.sets.insert(key, sessions);
            true
        };
        if changed {
            self.generation = self.generation.wrapping_add(1);
        }
        changed
    }

    fn seeds(&self, kind: Live) -> impl Iterator<Item = &LosslessString> {
        self.sets
            .iter()
            .filter(move |((live, _), _)| *live == kind)
            .flat_map(|(_, sessions)| sessions)
    }
}

/// Session classification prepared from committed state and live sources.
/// It is republished whenever either input changes, so reads never aggregate.
#[derive(Clone, Default)]
pub struct ActivityPartition {
    live_generation: u64,
    pub running: CowBTreeSet<LosslessString>,
    pub owed: CowBTreeSet<LosslessString>,
    pub running_roots: CowBTreeSet<LosslessString>,
    pub running_roots_by_active: CowBTreeSet<ActiveTimeKey>,
    pub running_children_by_active: CowBTreeSet<ActiveTimeKey>,
    pub running_children_by_parent: CowBTreeMap<LosslessString, CowBTreeSet<ActiveTimeKey>>,
    pub waiting_roots: CowBTreeSet<LosslessString>,
    pub(crate) live_waiting_roots: CowBTreeSet<LosslessString>,
    pub permission_roots: CowBTreeSet<LosslessString>,
    pub question_roots: CowBTreeSet<LosslessString>,
    pub waiting_roots_by_active: CowBTreeSet<ActiveTimeKey>,
    pub owed_roots: CowBTreeSet<LosslessString>,
    pub lost_roots: CowBTreeSet<LosslessString>,
}

impl ActivityPartition {
    fn compute(
        sessions: &SessionsPartition,
        status: &StatusPartition,
        reviews: &ReviewsPartition,
        live: &LiveSources,
    ) -> Self {
        let mut activity = Self {
            live_generation: live.generation,
            running: status.durable_running.clone(),
            owed: status.durable_owed.clone(),
            ..Self::default()
        };
        for id in live.seeds(Live::Running) {
            insert_ancestors_cow(sessions, id.clone(), &mut activity.running);
            insert_ancestors_cow(sessions, id.clone(), &mut activity.owed);
        }
        for id in live.seeds(Live::Owed) {
            insert_ancestors_cow(sessions, id.clone(), &mut activity.owed);
        }
        let root = |id: &LosslessString| sessions.root_by_id.get(id).cloned();
        let keyed = |id: &LosslessString| {
            let root = sessions.root_by_id.get(id)?;
            Some((root.clone(), sessions.by_id.get(root)?.active_time_key()))
        };
        for id in &activity.running {
            if let Some(entry) = sessions.by_id.get(id)
                && let Some(parent) = &entry.info.parent_id
            {
                let key = entry.active_time_key();
                activity.running_children_by_active.insert(key.clone());
                insert_into_cow_set_map(
                    &mut activity.running_children_by_parent,
                    parent.as_lossless().clone(),
                    key,
                );
            }
            if let Some((root, key)) = keyed(id) {
                activity.running_roots.insert(root);
                activity.running_roots_by_active.insert(key);
            }
        }
        for id in activity.owed.iter().filter_map(root) {
            activity.owed_roots.insert(id);
        }
        for id in live.seeds(Live::Permission).filter_map(root) {
            activity.permission_roots.insert(id);
        }
        for id in live.seeds(Live::Question).filter_map(root) {
            activity.question_roots.insert(id);
        }
        for id in live
            .seeds(Live::Waiting)
            .chain(activity.permission_roots.iter())
            .chain(activity.question_roots.iter())
            .filter_map(root)
        {
            activity.live_waiting_roots.insert(id);
        }
        for (id, key) in reviews
            .roots_with_open_reviews
            .iter()
            .chain(activity.live_waiting_roots.iter())
            .filter_map(keyed)
        {
            activity.waiting_roots.insert(id);
            activity.waiting_roots_by_active.insert(key);
        }
        for id in status.lost_sessions.iter().filter_map(root) {
            activity.lost_roots.insert(id);
        }
        activity
    }

    /// Sessions whose Active-order bucket differs between the two partitions.
    fn reclassified(&self, next: &Self) -> BTreeSet<LosslessString> {
        let mut changed = BTreeSet::new();
        for (left, right) in [
            (&self.running, &next.running),
            (&self.running_roots, &next.running_roots),
            (&self.waiting_roots, &next.waiting_roots),
        ] {
            changed.extend(left.iter().filter(|id| !right.contains(*id)).cloned());
            changed.extend(right.iter().filter(|id| !left.contains(*id)).cloned());
        }
        changed
    }
}

/// Scopes whose Active order changed in one publication.
#[derive(Default)]
struct Touched {
    changed: bool,
    projects: BTreeSet<LosslessString>,
    directories: BTreeSet<LosslessString>,
    normalized: BTreeSet<LosslessString>,
}

impl Touched {
    fn record(&mut self, entry: &SessionEntry) {
        self.changed = true;
        self.projects
            .insert(entry.info.project_id.as_lossless().clone());
        self.directories
            .insert(entry.info.location.directory.as_lossless().clone());
        if let Some(normalized) = &entry.normalized_directory {
            self.normalized.insert(normalized.clone());
        }
    }

    fn apply(self, next: &mut SessionIndexSnapshot) {
        if !self.changed {
            return;
        }
        next.active_order_revision = next.active_order_revision.saturating_add(1);
        let rev = next.revision;
        let revisions = Arc::make_mut(&mut next.revisions);
        for project in self.projects {
            if next.orders.by_project.contains_key(&project) {
                revisions.project_active_revision.insert(project, rev);
            } else {
                revisions.project_active_revision.remove(&project);
            }
        }
        for directory in self.directories {
            if next.orders.by_directory.contains_key(&directory) {
                revisions.directory_active_revision.insert(directory, rev);
            } else {
                revisions.directory_active_revision.remove(&directory);
            }
        }
        for normalized in self.normalized {
            if next
                .orders
                .scope_orders_for_normalized_directory(&normalized)
                .is_some()
            {
                revisions
                    .normalized_directory_active_revision
                    .insert(normalized, rev);
            } else {
                revisions
                    .normalized_directory_active_revision
                    .remove(&normalized);
            }
        }
    }
}

#[derive(Clone)]
pub struct SessionIndexSnapshot {
    pub boot_epoch: u64,
    pub revision: u64,
    pub active_order_revision: u64,
    pub sessions: Arc<SessionsPartition>,
    pub orders: Arc<OrdersPartition>,
    pub status: Arc<StatusPartition>,
    pub reviews: Arc<ReviewsPartition>,
    pub(super) tasks: super::orchestration::page::TaskIndex,
    pub(crate) boards: Boards,
    pub(super) projects: super::project::ProjectIndex,
    pub completed: Arc<CowBTreeSet<LosslessString>>,
    pub revisions: Arc<ScopedRevisions>,
    pub activity: Arc<ActivityPartition>,
}

impl SessionIndexSnapshot {
    pub fn len(&self) -> usize {
        self.sessions.by_id.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sessions.by_id.is_empty()
    }

    pub fn get(&self, id: &LosslessString) -> Option<&Arc<SessionEntry>> {
        self.sessions.by_id.get(id)
    }

    pub(crate) fn task(
        &self,
        id: &LosslessString,
    ) -> Option<&ycoding_schema::session_orchestration::Task> {
        self.tasks.get(id)
    }

    pub fn root_id_of(&self, id: &LosslessString) -> Option<&LosslessString> {
        self.sessions.root_by_id.get(id)
    }

    pub fn ancestors_of(
        &self,
        ids: impl IntoIterator<Item = LosslessString>,
    ) -> BTreeSet<LosslessString> {
        let mut family = BTreeSet::new();
        self.extend_ancestors_into(ids, &mut family);
        family
    }

    pub fn extend_ancestors_into(
        &self,
        ids: impl IntoIterator<Item = LosslessString>,
        out: &mut BTreeSet<LosslessString>,
    ) {
        for id in ids {
            let mut current = id;
            while out.insert(current.clone()) {
                match self
                    .sessions
                    .by_id
                    .get(&current)
                    .and_then(|entry| entry.info.parent_id.as_ref())
                {
                    Some(parent) => current = parent.as_lossless().clone(),
                    None => break,
                }
            }
        }
    }

    pub fn children_of(&self, parent_id: &LosslessString) -> Vec<Arc<SessionEntry>> {
        self.sessions
            .children_by_parent
            .get(parent_id)
            .map(|children| {
                children
                    .iter()
                    .filter_map(|child_id| self.sessions.by_id.get(child_id).cloned())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn roots_after(
        &self,
        after: Option<&LosslessString>,
    ) -> impl Iterator<Item = &Arc<SessionEntry>> + '_ {
        self.sessions
            .roots
            .range::<LosslessString, _>((
                after.map_or(Bound::Unbounded, Bound::Excluded),
                Bound::Unbounded,
            ))
            .filter_map(|id| self.sessions.by_id.get(id))
    }

    pub fn completed_after(
        &self,
        after: Option<&LosslessString>,
    ) -> impl Iterator<Item = &LosslessString> + '_ {
        self.completed.range::<LosslessString, _>((
            after.map_or(Bound::Unbounded, Bound::Excluded),
            Bound::Unbounded,
        ))
    }

    pub fn family_of(&self, root_id: &LosslessString) -> Vec<Arc<SessionEntry>> {
        self.sessions
            .family_members(root_id)
            .into_iter()
            .filter_map(|id| self.sessions.by_id.get(&id).cloned())
            .collect()
    }

    pub fn open_review_roots(&self) -> &CowBTreeSet<LosslessString> {
        &self.reviews.roots_with_open_reviews
    }

    pub fn open_reviews_for_root(&self, root_id: &LosslessString) -> Vec<Folded> {
        self.reviews
            .open_reviews_by_root
            .get(root_id)
            .map(|items| items.values().map(|item| (**item).clone()).collect())
            .unwrap_or_default()
    }

    pub fn open_reviews_for_root_map(
        &self,
        root_id: &LosslessString,
    ) -> Option<&CowBTreeMap<session_review::Id, Arc<Folded>>> {
        self.reviews.open_reviews_by_root.get(root_id)
    }

    pub fn has_any_open_review_in_family(&self, root_id: &LosslessString) -> bool {
        self.reviews.roots_with_any_open_reviews.contains(root_id)
    }

    pub fn open_reviews_all_unarchived(&self) -> Vec<Folded> {
        if self.reviews.open_reviews_unarchived.is_empty() {
            return Vec::new();
        }
        self.reviews
            .open_reviews_unarchived
            .values()
            .map(|item| (**item).clone())
            .collect()
    }

    pub fn open_reviews_unarchived_map(&self) -> &CowBTreeMap<session_review::Id, Arc<Folded>> {
        &self.reviews.open_reviews_unarchived
    }

    pub fn project_active_revision(&self, project: &LosslessString) -> u64 {
        self.revisions
            .project_active_revision
            .get(project)
            .copied()
            .unwrap_or(0)
    }

    pub fn directory_active_revision(&self, directory: &LosslessString) -> u64 {
        self.revisions
            .directory_active_revision
            .get(directory)
            .copied()
            .unwrap_or(0)
    }

    pub fn normalized_directory_active_revision(&self, directory: &LosslessString) -> u64 {
        self.revisions
            .normalized_directory_active_revision
            .get(directory)
            .copied()
            .unwrap_or(0)
    }

    pub fn scope_orders_for_project(&self, project: &LosslessString) -> Option<&ScopeOrders> {
        self.orders.by_project.get(project)
    }

    pub fn scope_orders_for_directory(&self, directory: &LosslessString) -> Option<&ScopeOrders> {
        self.orders.by_directory.get(directory)
    }

    pub fn scope_orders_for_normalized_directory(
        &self,
        directory: &LosslessString,
    ) -> Option<&ScopeOrders> {
        self.orders.scope_orders_for_normalized_directory(directory)
    }

    pub fn family_members(&self, root_id: &LosslessString) -> Vec<LosslessString> {
        self.sessions.family_members(root_id)
    }

    pub fn has_external_fork(&self, family: &[LosslessString]) -> bool {
        let members: BTreeSet<&LosslessString> = family.iter().collect();
        family.iter().any(|member| {
            self.sessions
                .forks_by_source
                .get(member)
                .is_some_and(|targets| targets.iter().any(|target| !members.contains(target)))
        })
    }

    pub fn idle_roots_before(&self, cutoff: i64) -> Vec<LosslessString> {
        let Some(roots) = self.scope_orders_for_parent(None) else {
            return Vec::new();
        };
        let upper = UpdatedKey::lower_bound(cutoff, "");
        let mut entries: Vec<(i64, LosslessString)> = roots
            .by_updated
            .range((Bound::Unbounded, Bound::Excluded(upper)))
            .map(|key| (key.updated, key.id().clone()))
            .collect();
        entries.sort();
        entries.into_iter().map(|(_, id)| id).collect()
    }

    pub fn scope_orders_for_workspace(&self, workspace: &LosslessString) -> Option<&ScopeOrders> {
        self.orders.by_workspace.get(workspace)
    }

    pub fn scope_orders_for_parent(&self, parent: Option<&LosslessString>) -> Option<&ScopeOrders> {
        let key = parent.cloned();
        self.orders.by_parent.get(&key)
    }

    pub fn list(&self, query: &Query) -> Vec<session::Info> {
        let limit = query.limit.unwrap_or(usize::MAX);
        if limit == 0 {
            return Vec::new();
        }
        let Some(scope_orders) = self.select_list_scope(query) else {
            return Vec::new();
        };

        let backward = query
            .anchor
            .as_ref()
            .is_some_and(|anchor| anchor.direction.as_str() == Some("previous"));
        let ascending = (query.order == Order::Ascending) != backward;
        let pattern = query
            .search
            .as_ref()
            .filter(|search| !search.is_empty())
            .map(|search| LikePattern::contains_substring(&lossless_text(search)));
        let anchor_spec = query
            .anchor
            .as_ref()
            .map(|anchor| (anchor.time.get(), lossless_text(anchor.id.as_lossless())));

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
                        Bound::Included(UpdatedKey::lower_bound(time.floor() as i64, ""))
                    }
                }
            };
            for key in scope_orders.by_updated.range((lower, Bound::Unbounded)) {
                let Some(entry) = self.sessions.by_id.get(key.id()) else {
                    continue;
                };
                if let Some((time, anchor_id)) = &anchor_spec
                    && compare_entry(entry, *time, anchor_id) != Ordering::Greater
                {
                    continue;
                }
                if !entry_matches_list_query(entry, query, pattern.as_ref()) {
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
                            Some(next) => Bound::Excluded(UpdatedKey::lower_bound(next, "")),
                            None => Bound::Unbounded,
                        }
                    }
                }
            };
            for key in scope_orders
                .by_updated
                .range((Bound::Unbounded, upper))
                .rev()
            {
                let Some(entry) = self.sessions.by_id.get(key.id()) else {
                    continue;
                };
                if let Some((time, anchor_id)) = &anchor_spec
                    && compare_entry(entry, *time, anchor_id) != Ordering::Less
                {
                    continue;
                }
                if !entry_matches_list_query(entry, query, pattern.as_ref()) {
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

    fn select_list_scope(&self, query: &Query) -> Option<&ScopeOrders> {
        let mut best: &ScopeOrders = &self.orders.global;

        if let Some(workspace) = query.workspace.as_ref().filter(|w| !w.is_empty()) {
            let orders = self.orders.by_workspace.get(workspace)?;
            if orders.len() < best.len() {
                best = orders;
            }
        }
        match &query.scope {
            Scope::All => {}
            Scope::Directory(directory) => {
                let orders = self.orders.by_directory.get(directory)?;
                if orders.len() < best.len() {
                    best = orders;
                }
            }
            Scope::Project(project) => {
                let orders = self.orders.by_project.get(project)?;
                if orders.len() < best.len() {
                    best = orders;
                }
            }
        }
        match &query.parent {
            None => {}
            Some(Parent::Root) => {
                let orders = self.orders.by_parent.get(&None)?;
                if orders.len() < best.len() {
                    best = orders;
                }
            }
            Some(Parent::Child(parent)) => {
                let key = Some(parent.as_lossless().clone());
                let orders = self.orders.by_parent.get(&key)?;
                if orders.len() < best.len() {
                    best = orders;
                }
            }
        }
        Some(best)
    }
}

#[derive(Clone, Copy)]
struct CatalogSupport {
    session: bool,
    task: bool,
    notification: bool,
    pending: bool,
    event: bool,
    shell: bool,
    external: bool,
    group: bool,
    projects: bool,
    directories: bool,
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
            shell: has(ShellTable::NAME),
            external: has(ExternalInvocationTable::NAME),
            group: has(ycoding_store::coordination::GroupTable::NAME),
            projects: has(ProjectTable::NAME),
            directories: has(DirectoryTable::NAME),
        }
    }
}

struct RegistryEntry {
    client: WeakClient,
    index: Weak<SessionIndex>,
}

/// Projection inputs committed while the index is degraded. Recovery
/// re-applies them after its rebuild snapshot, so a commit that lands between
/// that snapshot and the end of recovery is never lost. Re-applying a change
/// the snapshot already holds is harmless: rows are re-read by key and event
/// folds are guarded by sequence.
#[derive(Default)]
struct Backlog {
    bytes: usize,
    keys: Vec<(&'static str, Vec<u8>)>,
    events: Vec<Event>,
    overflowed: bool,
}

impl Backlog {
    fn record(&mut self, changed_keys: &[(&'static str, Vec<u8>)], events: &[Event]) {
        if self.overflowed {
            return;
        }
        for (table, key) in changed_keys
            .iter()
            .filter(|(table, _)| PROJECTED_TABLES.contains(table))
        {
            if !self.reserve(size_of::<(&str, Vec<u8>)>() + key.len()) {
                return;
            }
            self.keys.push((table, key.clone()));
        }
        for event in events.iter().filter(|event| is_indexed_event(event)) {
            if !self.reserve(
                size_of::<Event>()
                    + event.id.heap_bytes()
                    + event.aggregate_id.heap_bytes()
                    + event.type_.heap_bytes()
                    + event.data.heap_bytes(),
            ) {
                return;
            }
            self.events.push(event.clone());
        }
    }

    fn reserve(&mut self, bytes: usize) -> bool {
        self.bytes += bytes;
        if self.keys.len() + self.events.len() >= BACKLOG_LIMIT || self.bytes > 4 * 1024 * 1024 {
            *self = Self {
                overflowed: true,
                ..Self::default()
            };
            return false;
        }
        true
    }

    fn is_empty(&self) -> bool {
        !self.overflowed && self.keys.is_empty() && self.events.is_empty()
    }
}

type DegradedObserver = dyn Fn() -> bool + Send + Sync;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Recovery {
    pub recovered: bool,
    pub more: bool,
    pub reason: Option<&'static str>,
}

#[must_use]
pub struct DegradationObservation {
    index: Weak<SessionIndex>,
    wake: Weak<DegradedObserver>,
}

impl Drop for DegradationObservation {
    fn drop(&mut self) {
        if let (Some(index), Some(wake)) = (self.index.upgrade(), self.wake.upgrade()) {
            index.remove_observer(&wake);
        }
    }
}

pub struct FactHold(Arc<AtomicI64>);

impl FactHold {
    pub fn set(&self, sequence: Option<i64>) {
        self.0
            .store(sequence.unwrap_or(i64::MAX), AtomicOrdering::Release);
    }
}

type ResourceProbe = dyn Fn(&session::Id) -> bool + Send + Sync;
pub(super) type TaskGate = Arc<async_lock::RwLock<()>>;

pub struct SessionIndex {
    client: WeakClient,
    fact_holds: Mutex<Vec<Weak<AtomicI64>>>,
    support: CatalogSupport,
    boot_epoch: u64,
    current: ArcSwapOption<SessionIndexSnapshot>,
    /// Set while the published snapshot is behind committed state. Only
    /// changed while `backlog` is locked, so recovery and the commit observer
    /// agree on which commits the backlog must carry.
    needs_recovery: AtomicBool,
    backlog: Mutex<Backlog>,
    commit_gate: Mutex<()>,
    recovery_read: Mutex<Weak<Snapshot>>,
    degraded_observers: Mutex<Vec<Arc<DegradedObserver>>>,
    state: Mutex<()>,
    journal_sync: Mutex<()>,
    live: Mutex<LiveSources>,
    task_gates: super::step_boundary::Registry<TaskGate>,
    pub(super) resource_probe: OnceLock<Arc<ResourceProbe>>,
    pub(super) retention_cursor: Mutex<Option<Vec<u8>>>,
    projection_observation: OnceLock<ycoding_store::ProjectionObservation>,
}

impl SessionIndex {
    pub fn for_client(client: &Client) -> Arc<Self> {
        static REGISTRY: OnceLock<Mutex<BTreeMap<usize, RegistryEntry>>> = OnceLock::new();
        let identity = std::ptr::from_ref(client.metadata()).addr();
        let existing = {
            let mut registry = REGISTRY
                .get_or_init(Mutex::default)
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            registry.retain(|_, entry| {
                entry.index.strong_count() > 0 && entry.client.upgrade().is_some()
            });
            registry
                .get(&identity)
                .filter(|entry| entry.client.refers_to(client))
                .and_then(|entry| entry.index.upgrade())
        };
        if let Some(index) = existing {
            if index.current.load().is_none() {
                drop(
                    index
                        .state
                        .lock()
                        .unwrap_or_else(|error| error.into_inner()),
                );
            }
            return index;
        }

        let support = CatalogSupport::from_client(client);
        let index = Arc::new(Self {
            client: client.downgrade(),
            fact_holds: Mutex::default(),
            support,
            boot_epoch: next_boot_epoch(),
            current: ArcSwapOption::empty(),
            needs_recovery: AtomicBool::new(true),
            backlog: Mutex::default(),
            commit_gate: Mutex::default(),
            recovery_read: Mutex::default(),
            degraded_observers: Mutex::default(),
            state: Mutex::new(()),
            journal_sync: Mutex::new(()),
            live: Mutex::default(),
            task_gates: Arc::default(),
            resource_probe: OnceLock::new(),
            retention_cursor: Mutex::default(),
            projection_observation: OnceLock::new(),
        });
        let mut guard = index
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        {
            let mut registry = REGISTRY
                .get_or_init(Mutex::default)
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if let Some(entry) = registry.get(&identity)
                && entry.client.refers_to(client)
                && let Some(other) = entry.index.upgrade()
            {
                drop(registry);
                drop(guard);
                if other.current.load().is_none() {
                    drop(
                        other
                            .state
                            .lock()
                            .unwrap_or_else(|error| error.into_inner()),
                    );
                }
                return other;
            }
            registry.insert(
                identity,
                RegistryEntry {
                    client: client.downgrade(),
                    index: Arc::downgrade(&index),
                },
            );
        }
        // Starting in recovery sends commits made during the first scan to the
        // backlog, so the store writer never waits on `state` while it hydrates.
        index.attach_projection_observer(client);
        if let Err(error) = index
            .hydrate_locked(&mut guard, client)
            .and_then(|()| index.catch_up_locked(&mut guard, client))
        {
            tracing::warn!(
                cause = cause(&error),
                "session index projection degraded; reads report recovering"
            );
        }
        drop(guard);
        index
    }

    fn attach_projection_observer(self: &Arc<Self>, client: &Client) {
        let weak = Arc::downgrade(self);
        let observation =
            client.observe_projections(move |_changed, changed_keys, events, _position| {
                let Some(index) = weak.upgrade() else {
                    return false;
                };
                let gate = index
                    .commit_gate
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                if index.needs_recovery.load(AtomicOrdering::Acquire) {
                    let mut backlog = index
                        .backlog
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    if index.needs_recovery.load(AtomicOrdering::Acquire) {
                        backlog.record(changed_keys, events);
                        return true;
                    }
                }
                let has_indexed_key = changed_keys
                    .iter()
                    .any(|(table, _)| PROJECTED_TABLES.contains(table));
                let has_indexed_event = events.iter().any(is_indexed_event);
                if !has_indexed_key && !has_indexed_event {
                    return true;
                }
                let Some(client) = index.client.upgrade() else {
                    return false;
                };
                let mut guard = index
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                // A panic here would unregister this observer and leave the index
                // stale without marking it degraded, so it is caught and degrades.
                let applied = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    index.apply_projection_locked(&mut guard, &client, changed_keys, events)
                }))
                .unwrap_or(Err(Error::Rejected("session index projection panicked")));
                drop(guard);
                drop(gate);
                if let Err(error) = applied {
                    index.degrade(&error);
                }
                true
            });
        let _ = self.projection_observation.set(observation);
    }

    /// Marks the published snapshot as behind committed state. Readers get
    /// [`recovering`] until the owned maintenance workflow, woken here,
    /// rebuilds it with [`SessionIndex::recover_if_needed`].
    fn degrade(&self, error: &Error) {
        let first = {
            let _backlog = self
                .backlog
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            !self.needs_recovery.swap(true, AtomicOrdering::AcqRel)
        };
        if first {
            tracing::warn!(
                cause = cause(error),
                "session index projection degraded; reads report recovering"
            );
        }
        let observers = self
            .degraded_observers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        for wake in observers {
            if !wake() {
                self.remove_observer(&wake);
            }
        }
    }

    fn remove_observer(&self, wake: &Arc<DegradedObserver>) {
        self.degraded_observers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|active| !Arc::ptr_eq(active, wake));
    }

    /// Registers the workflow that recovers this index. `wake` runs on every
    /// degradation (on the committing thread, so it must not block) and stays
    /// registered while it returns `true`. It runs at once when the index is
    /// already degraded.
    pub fn on_degraded(
        self: &Arc<Self>,
        wake: impl Fn() -> bool + Send + Sync + 'static,
    ) -> DegradationObservation {
        let wake: Arc<DegradedObserver> = Arc::new(wake);
        let subscription = DegradationObservation {
            index: Arc::downgrade(self),
            wake: Arc::downgrade(&wake),
        };
        self.degraded_observers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(wake.clone());
        if self.is_degraded() && !wake() {
            self.remove_observer(&wake);
        }
        subscription
    }

    /// The current snapshot, or [`recovering`] while it is behind committed
    /// state. A degraded index never serves its last published snapshot, and
    /// a closed or fenced store reports its own error rather than absence.
    pub fn snapshot(&self) -> Result<Arc<SessionIndexSnapshot>, Error> {
        self.client.ensure_open()?;
        if self.needs_recovery.load(AtomicOrdering::Acquire) {
            return Err(recovering());
        }
        self.current.load_full().ok_or_else(recovering)
    }

    pub(super) fn recovery_snapshot(&self, client: &Client) -> Result<Arc<Snapshot>, Error> {
        let mut read = self
            .recovery_read
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(snapshot) = read.upgrade()
            && snapshot.projection_position() == Some(client.projection_position())
        {
            return Ok(snapshot);
        }
        let snapshot = Arc::new(client.background_projection_snapshot()?);
        *read = Arc::downgrade(&snapshot);
        Ok(snapshot)
    }

    pub(super) fn staging_during_recovery(&self) -> Option<std::sync::MutexGuard<'_, ()>> {
        if !self.is_degraded() {
            return None;
        }
        let guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        self.is_degraded().then_some(guard)
    }

    pub fn is_degraded(&self) -> bool {
        self.needs_recovery.load(AtomicOrdering::Acquire)
    }

    pub fn durable_lag(&self, client: &Client) -> Result<journal::ConsumerLag, Error> {
        journal::consumer_lag(client, SESSION_INDEX_CONSUMER, SESSION_INDEX_SCHEMA_VERSION)
    }

    pub fn sync_durable_journal(&self, client: &Client) -> Result<journal::ReplayReport, Error> {
        self.sync_durable_journal_with_limits(client, journal::JournalLimits::default())
    }

    pub fn sync_durable_journal_with_limits(
        &self,
        client: &Client,
        limits: journal::JournalLimits,
    ) -> Result<journal::ReplayReport, Error> {
        if !journal::supported(client) {
            return Err(Error::UnregisteredTable(
                ycoding_store::resources::KvTable::NAME,
            ));
        }
        let _sync = self
            .journal_sync
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (ingested_facts, _, ingest_more) = journal::ingest_business_facts(client, limits)?;
        let plan = {
            let snapshot = client.snapshot()?;
            journal::inspect_consumer(
                &snapshot,
                client.metadata(),
                SESSION_INDEX_CONSUMER,
                SESSION_INDEX_SCHEMA_VERSION,
            )?
        };
        if plan.rebuild_partitions > 0 {
            {
                self.stage_rebuild();
                let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                self.hydrate_locked(&mut guard, client)?;
                self.catch_up_locked(&mut guard, client)?;
            }
            journal::record_rebuild_checkpoints(
                client,
                SESSION_INDEX_CONSUMER,
                SESSION_INDEX_SCHEMA_VERSION,
                plan.next_build_epoch,
                &plan.meta,
            )?;
            return Ok(journal::ReplayReport {
                ingested_facts,
                applied: 0,
                duplicates_skipped: 0,
                rebuilt_partitions: plan.rebuild_partitions,
                held_partitions: 0,
                build_epoch: plan.next_build_epoch,
                has_more: ingest_more,
                rebuild_reason: plan.rebuild_reason,
            });
        }
        let mut report = journal::ReplayReport {
            ingested_facts,
            applied: 0,
            duplicates_skipped: 0,
            rebuilt_partitions: 0,
            held_partitions: 0,
            build_epoch: plan.current_build_epoch,
            has_more: ingest_more,
            rebuild_reason: None,
        };
        journal::apply_pending(
            client,
            SESSION_INDEX_CONSUMER,
            SESSION_INDEX_SCHEMA_VERSION,
            &plan.pending_partitions,
            &mut report,
            |entry| {
                let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                self.apply_journal_entry_locked(&mut guard, client, entry)
            },
        )?;
        Ok(report)
    }

    fn stage_rebuild(&self) {
        let _gate = self
            .commit_gate
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut backlog = self.backlog.lock().unwrap_or_else(PoisonError::into_inner);
        *backlog = Backlog::default();
        self.needs_recovery.store(true, AtomicOrdering::Release);
    }

    pub fn retirement_hold(&self, client: &Client) -> Result<Option<i64>, Error> {
        let journal = if journal::supported(client) {
            Some(journal::position(&client.snapshot()?)?)
        } else {
            None
        };
        Ok(self.reader_hold().into_iter().chain(journal).min())
    }

    pub fn hold_facts(&self) -> FactHold {
        let hold = Arc::new(AtomicI64::new(i64::MAX));
        let mut holds = self
            .fact_holds
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        holds.retain(|held| held.strong_count() > 0);
        holds.push(Arc::downgrade(&hold));
        FactHold(hold)
    }

    fn reader_hold(&self) -> Option<i64> {
        self.fact_holds
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter_map(Weak::upgrade)
            .map(|held| held.load(AtomicOrdering::Acquire))
            .filter(|sequence| *sequence != i64::MAX)
            .min()
    }

    fn apply_journal_entry_locked(
        &self,
        guard: &mut (),
        client: &Client,
        entry: &journal::JournalEntry,
    ) -> Result<(), Error> {
        if let Some(&table) = PROJECTED_TABLES
            .iter()
            .find(|&&name| name == entry.table.as_str())
        {
            return self.apply_projection_locked(
                guard,
                client,
                &[(table, entry.entity_key.clone())],
                &[],
            );
        }
        if entry.table == EventTable::NAME && self.support.event {
            let event = {
                let snapshot = client.snapshot()?;
                skip::get::<EventTable>(&snapshot, &entry.entity_key, STAGE)?
            };
            if let Some(event) = event {
                return self.apply_projection_locked(guard, client, &[], &[event]);
            }
        }
        Ok(())
    }

    pub fn publish_derived_changes(
        &self,
        client: &Client,
        changed_keys: &[(&str, Vec<u8>)],
        op: &str,
        limits: journal::JournalLimits,
    ) -> Result<journal::PublishResult, Error> {
        let changes = changed_keys
            .iter()
            .map(|(table, raw)| {
                let (domain, owner_key, _) = journal::route_table_change(table, raw);
                journal::ChangeInput {
                    table: (*table).to_owned(),
                    entity_key: raw.clone(),
                    owner_key,
                    domain,
                    op: op.to_owned(),
                    fact_seq: None,
                    views: vec![SESSION_INDEX_CONSUMER.to_owned()],
                }
            })
            .collect();
        journal::publish_changes(client, changes, limits)
    }

    pub fn recover_if_needed_observed(
        &self,
        client: &Client,
        progress: std::rc::Rc<dyn Fn()>,
    ) -> Result<Recovery, Error> {
        journal::observe_writes(progress, || self.recover_if_needed(client))
    }

    /// Rebuilds a degraded index from committed rows, then re-applies the
    /// changes committed while it rebuilt. Commands are never replayed.
    pub fn recover_if_needed(&self, client: &Client) -> Result<Recovery, Error> {
        let degraded =
            self.needs_recovery.load(AtomicOrdering::Acquire) || self.current.load().is_none();
        let mut recovery = Recovery::default();
        if !degraded {
            if journal::supported(client) {
                let lag = self.durable_lag(client)?;
                if lag.partitions_needing_rebuild > 0
                    || lag.total_pending > 0
                    || lag.uningested_facts > 0
                {
                    let report = self.sync_durable_journal(client)?;
                    recovery.recovered = report.rebuilt_partitions > 0 || report.applied > 0;
                    recovery.more = report.has_more;
                    recovery.reason = report.rebuild_reason;
                }
            }
        } else {
            {
                let mut guard = self.state.lock().unwrap_or_else(|error| error.into_inner());
                if self.needs_recovery.load(AtomicOrdering::Acquire)
                    || self.current.load().is_none()
                {
                    // Everything recorded so far committed before the rebuild snapshot.
                    *self
                        .backlog
                        .lock()
                        .unwrap_or_else(|error| error.into_inner()) = Backlog::default();
                    self.hydrate_locked(&mut guard, client)?;
                    self.catch_up_locked(&mut guard, client)?;
                    recovery.recovered = true;
                    recovery.reason = Some("degraded");
                }
            }
            if recovery.recovered && journal::supported(client) {
                let report = self.sync_durable_journal(client)?;
                recovery.more = report.has_more;
                recovery.reason = recovery.reason.or(report.rebuild_reason);
            }
        }
        let skills = crate::session::skill_status::recover_durable_if_needed(client)?;
        let incidents = crate::model_incident::recover_durable_if_needed(client)?;
        Ok(Recovery {
            recovered: recovery.recovered || skills.recovered || incidents.recovered,
            more: recovery.more || skills.more || incidents.more,
            reason: recovery.reason.or(skills.reason).or(incidents.reason),
        })
    }

    fn catch_up_locked(&self, guard: &mut (), client: &Client) -> Result<(), Error> {
        for _ in 0..CATCH_UP_ROUNDS {
            let pending = {
                let mut backlog = self
                    .backlog
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if backlog.is_empty() {
                    self.needs_recovery.store(false, AtomicOrdering::Release);
                    return Ok(());
                }
                std::mem::take(&mut *backlog)
            };
            if pending.overflowed {
                self.hydrate_locked(guard, client)?;
            } else {
                self.apply_projection_locked(guard, client, &pending.keys, &pending.events)?;
            }
        }
        Err(Error::Rejected(
            "session index projection is still catching up with commits",
        ))
    }

    /// Point lookup. While the projection recovers, this reads the committed
    /// row instead, so command paths stay correct without serving a stale
    /// entry.
    pub fn get_cached(&self, id: &session::Id) -> Result<Option<Arc<SessionEntry>>, Error> {
        match self.snapshot() {
            Ok(snapshot) => Ok(snapshot.get(id.as_lossless()).cloned()),
            Err(error) if is_recovering(&error) => {
                if !self.support.session {
                    return Ok(None);
                }
                let client = self.client.upgrade().ok_or(Error::Closed)?;
                self.recovery_snapshot(&client)?
                    .get::<SessionTable>(&key(id.as_lossless()))?
                    .map(|row| SessionEntry::from_row(&row).map(Arc::new))
                    .transpose()
            }
            Err(error) => Err(error),
        }
    }

    pub fn root_id_of(&self, id: &LosslessString) -> Result<Option<LosslessString>, Error> {
        Ok(self.snapshot()?.root_id_of(id).cloned())
    }

    pub fn children_of(&self, parent_id: &LosslessString) -> Result<Vec<Arc<SessionEntry>>, Error> {
        Ok(self.snapshot()?.children_of(parent_id))
    }

    pub(super) fn task_gate(
        &self,
        id: &LosslessString,
    ) -> Arc<super::step_boundary::Keyed<TaskGate>> {
        super::step_boundary::Keyed::acquire(&self.task_gates, id.clone(), TaskGate::default)
    }

    pub(super) fn control_in_flight(&self, id: &LosslessString) -> bool {
        let Ok(gates) = self.task_gates.try_lock() else {
            return true;
        };
        gates.get(id).is_some_and(|gate| gate.strong_count() > 0)
    }

    pub(super) fn has_live_work(&self, id: &session::Id) -> bool {
        let Ok(live) = self.live.try_lock() else {
            return true;
        };
        let busy = live
            .sets
            .values()
            .any(|owners| owners.contains(id.as_lossless()));
        drop(live);
        busy || self.resource_probe.get().is_some_and(|held| held(id))
    }

    /// Replaces one live source's Session set and republishes the prepared
    /// activity when the set changed. It never reads the store, so producers
    /// may call it while holding their own locks.
    pub(crate) fn set_live(&self, kind: Live, source: u64, sessions: BTreeSet<LosslessString>) {
        let mut live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
        if !live.replace(kind, source, sessions) {
            return;
        }
        let Some(current) = self.current.load_full() else {
            return;
        };
        self.publish(
            &live,
            Some(&current),
            (*current).clone(),
            Touched::default(),
            true,
        );
    }

    /// Publishes `next`, derived from `base`, with its activity folded in.
    /// Callers hold `live`, which orders publication with [`Self::set_live`].
    fn publish(
        &self,
        live: &LiveSources,
        base: Option<&SessionIndexSnapshot>,
        mut next: SessionIndexSnapshot,
        mut touched: Touched,
        recompute: bool,
    ) {
        if let Some(current) = self.current.load_full() {
            next.revision = next.revision.max(current.revision.saturating_add(1));
        }
        if recompute || next.activity.live_generation != live.generation {
            let activity =
                ActivityPartition::compute(&next.sessions, &next.status, &next.reviews, live);
            if let Some(base) = base {
                for id in base.activity.reclassified(&activity) {
                    if let Some(entry) = next
                        .sessions
                        .by_id
                        .get(&id)
                        .or_else(|| base.sessions.by_id.get(&id))
                    {
                        touched.record(entry);
                    }
                }
            }
            next.activity = Arc::new(activity);
        }
        touched.apply(&mut next);
        self.current.store(Some(Arc::new(next)));
    }

    fn hydrate_locked(&self, _guard: &mut (), client: &Client) -> Result<(), Error> {
        let db_snap = client.snapshot()?;
        let next_revision = self
            .current
            .load_full()
            .map_or(1, |prev| prev.revision.saturating_add(1));
        let next_active_order_revision = self.current.load_full().map_or(next_revision, |prev| {
            prev.active_order_revision.saturating_add(1)
        });

        let mut sessions = SessionsPartition::default();
        let mut orders = OrdersPartition::default();
        let mut status = StatusPartition::default();
        let mut reviews = ReviewsPartition::default();
        let mut revisions = ScopedRevisions::default();
        let mut completed = CowBTreeSet::new();
        let mut projects = super::project::ProjectIndex::default();
        if self.support.projects {
            visit::<ProjectTable>(&db_snap, |row| {
                projects.project(&row.id.clone(), Some(row));
                Ok(())
            })?;
        }
        if self.support.directories {
            visit::<DirectoryTable>(&db_snap, |row| {
                projects.directory(&DirectoryTable::primary_key(&row), Some(row));
                Ok(())
            })?;
        }

        if self.support.session {
            let complete = visit::<SessionTable>(&db_snap, |row| {
                let entry = Arc::new(SessionEntry::from_row(&row)?);
                let id = entry.info.id.as_lossless().clone();
                if let Some(parent) = &entry.info.parent_id {
                    insert_into_cow_set_map(
                        &mut sessions.children_by_parent,
                        parent.as_lossless().clone(),
                        id.clone(),
                    );
                }
                if let Some(source) = &entry.fork_source {
                    insert_into_cow_set_map(
                        &mut sessions.forks_by_source,
                        source.clone(),
                        id.clone(),
                    );
                }
                if entry.goal_active {
                    status.active_goal_sessions.insert(id.clone());
                }
                projects.session(None, Some(&entry));
                orders.insert(&entry);
                revisions
                    .project_active_revision
                    .insert(entry.info.project_id.as_lossless().clone(), next_revision);
                revisions.directory_active_revision.insert(
                    entry.info.location.directory.as_lossless().clone(),
                    next_revision,
                );
                if let Some(normalized) = &entry.normalized_directory {
                    revisions
                        .normalized_directory_active_revision
                        .insert(normalized.clone(), next_revision);
                }
                if entry.info.parent_id.is_none() {
                    sessions.roots.insert(id.clone());
                }
                sessions.by_id.insert(id, entry);
                Ok(())
            })?;
            status.incomplete_ownership |= !complete;
            sessions.rebuild_all_roots();
        }

        if self.support.pending {
            visit::<PendingTable>(&db_snap, |row| {
                status.insert_pending(row);
                Ok(())
            })?;
        }

        if self.support.notification {
            load_undelivered_notifications(&db_snap, self.support.event, &mut status)?;
        }

        if self.support.event && self.support.session {
            let session_ids: Vec<LosslessString> = sessions.by_id.keys().cloned().collect();
            for sid in &session_ids {
                journal::read_rows(1);
                let (items, last_seq) = review_fold::fold_session(&db_snap, sid)?;
                if !items.is_empty() {
                    reviews.reviews_by_session.insert(
                        sid.clone(),
                        Arc::new(SessionReviews::from_items(items, last_seq)),
                    );
                }
                if let Some(marker) = latest_execution_marker(&db_snap, sid)? {
                    status.execution_markers.insert(sid.clone(), marker);
                }
                if latest_event(&db_snap, sid, COMPLETED)?.is_some() {
                    completed.insert(sid.clone());
                }
            }
            reviews.rebuild_aggregates(&sessions);
            status.rebuild_all_failed_roots(&sessions);
        }

        if self.support.external {
            let complete = visit::<ExternalInvocationTable>(&db_snap, |row| {
                status.track_invocation(row);
                Ok(())
            })?;
            status.incomplete_ownership |= !complete;
        }
        if self.support.shell {
            let mut lost_sids = BTreeSet::new();
            let complete = visit::<ShellTable>(&db_snap, |row| {
                status
                    .owned_shells
                    .update(row.id.clone(), row.session_id.clone());
                if row.time_lost.is_none() {
                    return Ok(());
                }
                let Some(sid) = row.session_id else {
                    return Ok(());
                };
                let task_terminal = self.support.task
                    && is_terminal_task(
                        skip::get::<TaskTable>(&db_snap, &key(&sid), STAGE)?.as_ref(),
                    );
                status.upsert_lost_shell_record(
                    row.id,
                    LostShellRecord {
                        session_id: sid.clone(),
                        start_seq: row.start_seq,
                        task_terminal,
                    },
                );
                lost_sids.insert(sid);
                Ok(())
            })?;
            status.incomplete_ownership |= !complete;
            for sid in lost_sids {
                status.reevaluate_lost_shells_for_session(&sessions, &sid);
            }
        }

        let mut tasks = super::orchestration::page::TaskIndex::default();
        if self.support.task {
            visit::<TaskTable>(&db_snap, |task| {
                tasks.put(
                    &task,
                    sessions.by_id.get(&task.session_id),
                    reviews.items(&task.session_id),
                )?;
                if is_active_task(&task) {
                    status.active_tasks.insert(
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
        }

        let mut boards = Boards::default();
        if self.support.group && self.support.event {
            visit::<ycoding_store::coordination::GroupTable>(&db_snap, |row| {
                journal::read_rows(1);
                boards.load(&db_snap, &row.id)
            })?;
        }
        drop(db_snap);
        status.recompute_lost_sessions();
        status.recompute_durable_outstanding(&sessions);

        let snapshot = SessionIndexSnapshot {
            boot_epoch: self.boot_epoch,
            revision: next_revision,
            active_order_revision: next_active_order_revision,
            sessions: Arc::new(sessions),
            orders: Arc::new(orders),
            status: Arc::new(status),
            reviews: Arc::new(reviews),
            tasks,
            boards,
            projects,
            completed: Arc::new(completed),
            revisions: Arc::new(revisions),
            activity: Arc::default(),
        };
        let live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
        self.publish(&live, None, snapshot, Touched::default(), true);
        Ok(())
    }

    fn apply_projection_locked(
        &self,
        guard: &mut (),
        client: &Client,
        changed_keys: &[(&'static str, Vec<u8>)],
        events: &[Event],
    ) -> Result<(), Error> {
        let Some(existing) = self.current.load_full() else {
            return self.hydrate_locked(guard, client);
        };

        let mut session_keys = BTreeSet::<&[u8]>::new();
        let mut task_keys = BTreeSet::<Vec<u8>>::new();
        for event in events {
            if event
                .type_
                .as_str()
                .is_some_and(review_fold::is_review_event)
                && existing.tasks.get(&event.aggregate_id).is_some()
            {
                task_keys.insert(key(&event.aggregate_id));
            }
        }
        let mut pending_keys = BTreeSet::<&[u8]>::new();
        let mut notification_keys = BTreeSet::<&[u8]>::new();
        let mut shell_keys = BTreeSet::<&[u8]>::new();
        let mut external_keys = BTreeSet::<&[u8]>::new();
        for (table, raw_key) in changed_keys {
            if *table == SessionTable::NAME {
                session_keys.insert(raw_key.as_slice());
            } else if *table == TaskTable::NAME {
                task_keys.insert(raw_key.clone());
            } else if *table == PendingTable::NAME {
                pending_keys.insert(raw_key.as_slice());
            } else if *table == NotificationTable::NAME {
                notification_keys.insert(raw_key.as_slice());
            } else if *table == ShellTable::NAME {
                shell_keys.insert(raw_key.as_slice());
            } else if *table == ExternalInvocationTable::NAME {
                external_keys.insert(raw_key.as_slice());
            }
        }

        let project_keys = changed_keys
            .iter()
            .filter(|(name, _)| matches!(*name, ProjectTable::NAME | DirectoryTable::NAME))
            .collect::<BTreeSet<_>>();
        let has_key_updates = !project_keys.is_empty()
            || !session_keys.is_empty()
            || !task_keys.is_empty()
            || !pending_keys.is_empty()
            || !notification_keys.is_empty()
            || !shell_keys.is_empty()
            || !external_keys.is_empty();
        let db_snap = if has_key_updates {
            Some(client.snapshot()?)
        } else {
            None
        };

        let mut next = (*existing).clone();
        next.revision = existing.revision.saturating_add(1);
        for (table, raw) in project_keys {
            let snapshot = db_snap.as_ref().expect("snapshot for project key");
            if *table == ProjectTable::NAME {
                let id = decode_string_key(raw).ok_or(Error::Rejected("invalid project key"))?;
                next.projects
                    .project(&id, skip::get::<ProjectTable>(snapshot, raw, STAGE)?);
            } else {
                next.projects
                    .directory(raw, skip::get::<DirectoryTable>(snapshot, raw, STAGE)?);
            }
        }

        let mut touched = Touched::default();
        let mut roots_changed = false;
        let mut durable_outstanding_dirty = false;
        let mut lost_sessions_dirty = false;
        let mut roots_for_failed_recompute = BTreeSet::<LosslessString>::new();
        let mut lost_shell_sids_dirty = BTreeSet::<LosslessString>::new();
        let mut sids_for_review_sync = Vec::<(
            LosslessString,
            Option<LosslessString>,
            Option<Arc<SessionReviews>>,
        )>::new();
        let mut active_time_changed = Vec::<LosslessString>::new();

        if !session_keys.is_empty() && self.support.session {
            let db_snap = db_snap.as_ref().expect("db snapshot opened for key lookup");
            let mut root_seeds = Vec::new();

            for raw_key in session_keys {
                let Some(sid) = decode_string_key(raw_key) else {
                    continue;
                };
                let stored = match skip::get::<SessionTable>(db_snap, raw_key, STAGE)? {
                    Some(row) => skip::usable(
                        SessionEntry::from_row(&row),
                        STAGE,
                        &skip::item(raw_key),
                        skip::UNUSABLE,
                    )?,
                    None => None,
                };
                match stored {
                    Some(entry) => {
                        let entry = Arc::new(entry);
                        let old = next.sessions.by_id.get(&sid).cloned();
                        if old.as_ref().is_some_and(|o| o.same_content(&entry)) {
                            continue;
                        }
                        next.projects.session(old.as_deref(), Some(&entry));
                        let old_root = next.sessions.root_by_id.get(&sid).cloned();

                        let archived_changed =
                            old.as_ref().is_none_or(|o| o.archived != entry.archived);
                        if next.tasks.get(&sid).is_some()
                            && (archived_changed
                                || old.as_ref().is_some_and(|prior| {
                                    prior.pinned != entry.pinned
                                        || prior.info.model != entry.info.model
                                }))
                        {
                            task_keys.insert(raw_key.to_owned());
                        }
                        let order_keys_changed =
                            old.as_ref().is_none_or(|o| o.order_keys_differ(&entry));
                        let order_rev_changed =
                            old.as_ref().is_none_or(|o| o.active_order_differs(&entry));
                        let parent_changed = old
                            .as_ref()
                            .is_none_or(|o| o.info.parent_id != entry.info.parent_id);
                        let fork_changed = old
                            .as_ref()
                            .is_none_or(|o| o.fork_source != entry.fork_source);
                        let goal_changed = old
                            .as_ref()
                            .is_none_or(|o| o.goal_active != entry.goal_active);
                        let active_key_changed = old
                            .as_ref()
                            .is_some_and(|o| o.active_time_key() != entry.active_time_key());

                        let sessions = Arc::make_mut(&mut next.sessions);
                        sessions.by_id.insert(sid.clone(), Arc::clone(&entry));

                        if fork_changed {
                            if let Some(old_source) =
                                old.as_ref().and_then(|o| o.fork_source.as_ref())
                            {
                                remove_from_cow_set_map(
                                    &mut sessions.forks_by_source,
                                    old_source,
                                    &sid,
                                );
                            }
                            if let Some(new_source) = &entry.fork_source {
                                insert_into_cow_set_map(
                                    &mut sessions.forks_by_source,
                                    new_source.clone(),
                                    sid.clone(),
                                );
                            }
                        }

                        if parent_changed {
                            if let Some(old_parent) =
                                old.as_ref().and_then(|o| o.info.parent_id.as_ref())
                            {
                                remove_from_cow_set_map(
                                    &mut sessions.children_by_parent,
                                    old_parent.as_lossless(),
                                    &sid,
                                );
                            }
                            if let Some(new_parent) = &entry.info.parent_id {
                                insert_into_cow_set_map(
                                    &mut sessions.children_by_parent,
                                    new_parent.as_lossless().clone(),
                                    sid.clone(),
                                );
                                sessions.roots.remove(&sid);
                            } else {
                                sessions.roots.insert(sid.clone());
                            }
                            root_seeds.push(sid.clone());
                            if let Some(root) = &old_root {
                                roots_for_failed_recompute.insert(root.clone());
                            }
                        }

                        if order_keys_changed {
                            let orders = Arc::make_mut(&mut next.orders);
                            if let Some(o) = &old {
                                orders.remove(o);
                            }
                            orders.insert(&entry);
                        }

                        if order_rev_changed {
                            if let Some(o) = &old {
                                touched.record(o);
                            }
                            touched.record(&entry);
                        }

                        if goal_changed {
                            let status = Arc::make_mut(&mut next.status);
                            if entry.goal_active {
                                status.active_goal_sessions.insert(sid.clone());
                            } else {
                                status.active_goal_sessions.remove(&sid);
                            }
                            durable_outstanding_dirty = true;
                        }

                        if active_key_changed {
                            active_time_changed.push(sid.clone());
                        }

                        if archived_changed
                            && let Some(existing_rev) =
                                next.reviews.reviews_by_session.get(&sid).cloned()
                        {
                            sids_for_review_sync.push((sid.clone(), old_root, Some(existing_rev)));
                        }

                        if old.is_none() && next.status.lost_shells_by_session.contains_key(&sid) {
                            lost_shell_sids_dirty.insert(sid);
                        }
                    }
                    None => {
                        next.projects
                            .session(next.sessions.by_id.get(&sid).map(Arc::as_ref), None);
                        let old_root = next.sessions.root_by_id.get(&sid).cloned();
                        if next.tasks.get(&sid).is_some() {
                            task_keys.insert(raw_key.to_owned());
                        }
                        let old = if next.sessions.by_id.contains_key(&sid) {
                            let sessions = Arc::make_mut(&mut next.sessions);
                            let removed = sessions.by_id.remove(&sid);
                            sessions.roots.remove(&sid);
                            if let Some(o) = &removed
                                && let Some(parent) = &o.info.parent_id
                            {
                                remove_from_cow_set_map(
                                    &mut sessions.children_by_parent,
                                    parent.as_lossless(),
                                    &sid,
                                );
                            }
                            if let Some(o) = &removed
                                && let Some(source) = &o.fork_source
                            {
                                remove_from_cow_set_map(
                                    &mut sessions.forks_by_source,
                                    source,
                                    &sid,
                                );
                            }
                            removed
                        } else {
                            None
                        };
                        if let Some(o) = &old {
                            Arc::make_mut(&mut next.orders).remove(o);
                            touched.record(o);
                            root_seeds.push(sid.clone());
                            if let Some(root) = &old_root {
                                roots_for_failed_recompute.insert(root.clone());
                            }
                        }

                        let task_keys_to_remove: Vec<LosslessString> = next
                            .status
                            .active_tasks
                            .iter()
                            .filter(|(k, task)| *k == &sid || task.parent_id == sid)
                            .map(|(k, _)| k.clone())
                            .collect();
                        let notice_keys_to_remove: Vec<LosslessString> = next
                            .status
                            .undelivered_notifications
                            .iter()
                            .filter(|(_, notice)| {
                                notice.parent_id == sid || notice.task_session_id == sid
                            })
                            .map(|(k, _)| k.clone())
                            .collect();
                        let status_needs_cleanup = next.status.active_goal_sessions.contains(&sid)
                            || next.status.pending_sessions.contains(&sid)
                            || next.status.execution_markers.contains_key(&sid)
                            || next.status.failed_roots.contains(&sid)
                            || !task_keys_to_remove.is_empty()
                            || !notice_keys_to_remove.is_empty();
                        if status_needs_cleanup {
                            let status = Arc::make_mut(&mut next.status);
                            if status.active_goal_sessions.remove(&sid) {
                                durable_outstanding_dirty = true;
                            }
                            if status.remove_all_pending_for_session(&sid) {
                                durable_outstanding_dirty = true;
                            }
                            for k in task_keys_to_remove {
                                status.active_tasks.remove(&k);
                                durable_outstanding_dirty = true;
                            }
                            for k in notice_keys_to_remove {
                                status.forget_notification(&k);
                                if status.lost_notifications.remove(&k).is_some() {
                                    lost_sessions_dirty = true;
                                }
                                durable_outstanding_dirty = true;
                            }
                            status.execution_markers.remove(&sid);
                            status.failed_roots.remove(&sid);
                        }
                        if next.status.lost_shells_by_session.contains_key(&sid) {
                            lost_shell_sids_dirty.insert(sid.clone());
                        }
                        if next.completed.contains(&sid) {
                            Arc::make_mut(&mut next.completed).remove(&sid);
                        }

                        let reviews_needs_cleanup =
                            next.reviews.reviews_by_session.contains_key(&sid)
                                || next.reviews.roots_with_open_reviews.contains(&sid)
                                || next.reviews.roots_with_any_open_reviews.contains(&sid);
                        if reviews_needs_cleanup {
                            let reviews = Arc::make_mut(&mut next.reviews);
                            let old_rev = reviews.reviews_by_session.remove(&sid);
                            if old_rev.is_some() {
                                sids_for_review_sync.push((sid.clone(), old_root, old_rev));
                            }
                            reviews.roots_with_open_reviews.remove(&sid);
                            reviews.open_reviews_by_root.remove(&sid);
                            reviews.roots_with_any_open_reviews.remove(&sid);
                        }
                    }
                }
            }

            if !root_seeds.is_empty() {
                roots_changed = true;
                let sessions = Arc::make_mut(&mut next.sessions);
                let root_changes = sessions.recompute_roots_for_subtree(root_seeds);
                for (member_id, old_root, new_root) in root_changes {
                    if let Some(root) = &old_root {
                        roots_for_failed_recompute.insert(root.clone());
                    }
                    if let Some(root) = &new_root {
                        roots_for_failed_recompute.insert(root.clone());
                    }
                    if let Some(existing_rev) =
                        next.reviews.reviews_by_session.get(&member_id).cloned()
                    {
                        sids_for_review_sync.push((member_id, old_root, Some(existing_rev)));
                    }
                    if next.status.has_any_durable_sources() {
                        durable_outstanding_dirty = true;
                    }
                }
            }
        }

        if !pending_keys.is_empty() && self.support.pending {
            let db_snap = db_snap.as_ref().expect("db snapshot opened for key lookup");
            for raw_key in pending_keys {
                let Some(pending_id) = decode_string_key(raw_key) else {
                    continue;
                };
                match skip::get::<PendingTable>(db_snap, raw_key, STAGE)? {
                    Some(row) => {
                        Arc::make_mut(&mut next.status).insert_pending(row);
                        durable_outstanding_dirty = true;
                    }
                    None => {
                        if next.status.pending_by_id.contains_key(&pending_id) {
                            Arc::make_mut(&mut next.status).remove_pending(&pending_id);
                            durable_outstanding_dirty = true;
                        }
                    }
                }
            }
        }

        if !notification_keys.is_empty() && self.support.notification {
            let db_snap = db_snap.as_ref().expect("db snapshot opened for key lookup");
            for raw_key in notification_keys {
                let Some(notice_id) = decode_string_key(raw_key) else {
                    continue;
                };
                match ownership_row::<NotificationTable>(db_snap, raw_key, &mut next.status)? {
                    Some(notice) if notice.delivered == 0 => {
                        let is_lost = self.support.event
                            && skip::get::<EventTable>(
                                db_snap,
                                &key(&restart_lost_id(&notice.task_session_id, notice.revision)),
                                STAGE,
                            )?
                            .is_some();
                        let status = Arc::make_mut(&mut next.status);
                        status.notify(
                            notice.id.clone(),
                            UndeliveredNotification {
                                parent_id: notice.parent_id.clone(),
                                task_session_id: notice.task_session_id,
                                revision: notice.revision,
                            },
                        );
                        durable_outstanding_dirty = true;
                        if is_lost {
                            status
                                .lost_notifications
                                .insert(notice.id, notice.parent_id);
                            lost_sessions_dirty = true;
                        } else if status.lost_notifications.remove(&notice.id).is_some() {
                            lost_sessions_dirty = true;
                        }
                    }
                    _ => {
                        if next
                            .status
                            .undelivered_notifications
                            .contains_key(&notice_id)
                            || next.status.lost_notifications.contains_key(&notice_id)
                        {
                            let status = Arc::make_mut(&mut next.status);
                            status.forget_notification(&notice_id);
                            if status.lost_notifications.remove(&notice_id).is_some() {
                                lost_sessions_dirty = true;
                            }
                            durable_outstanding_dirty = true;
                        }
                    }
                }
            }
        }

        if !external_keys.is_empty() && self.support.external {
            let db_snap = db_snap.as_ref().expect("db snapshot opened for key lookup");
            for raw_key in external_keys {
                if let Some(row) =
                    ownership_row::<ExternalInvocationTable>(db_snap, raw_key, &mut next.status)?
                {
                    Arc::make_mut(&mut next.status).track_invocation(row);
                } else if let Some(id) = decode_string_key(raw_key) {
                    Arc::make_mut(&mut next.status)
                        .external_work
                        .update(id, None);
                }
            }
        }

        if !shell_keys.is_empty() && self.support.shell {
            let db_snap = db_snap.as_ref().expect("db snapshot opened for key lookup");
            for raw_key in shell_keys {
                let Some(shell_id) = decode_string_key(raw_key) else {
                    continue;
                };
                let row = ownership_row::<ShellTable>(db_snap, raw_key, &mut next.status)?;
                Arc::make_mut(&mut next.status).owned_shells.update(
                    shell_id.clone(),
                    row.as_ref().and_then(|row| row.session_id.clone()),
                );
                match row {
                    Some(Shell {
                        id,
                        session_id: Some(sid),
                        time_lost: Some(_),
                        start_seq,
                        ..
                    }) => {
                        let task_terminal = self.support.task
                            && is_terminal_task(
                                skip::get::<TaskTable>(db_snap, &key(&sid), STAGE)?.as_ref(),
                            );
                        Arc::make_mut(&mut next.status).upsert_lost_shell_record(
                            id,
                            LostShellRecord {
                                session_id: sid.clone(),
                                start_seq,
                                task_terminal,
                            },
                        );
                        lost_shell_sids_dirty.insert(sid);
                    }
                    _ => {
                        if next.status.lost_shell_records.contains_key(&shell_id) {
                            Arc::make_mut(&mut next.status).remove_lost_shell_record(&shell_id);
                            lost_sessions_dirty = true;
                        }
                    }
                }
            }
        }

        for (sid, old_root, old_rev) in sids_for_review_sync {
            Arc::make_mut(&mut next.reviews).sync_session(
                &next.sessions,
                &sid,
                old_root.as_ref(),
                old_rev.as_deref(),
            );
        }

        let mut review_events = BTreeMap::<session::Id, Vec<&Event>>::new();
        for event in events {
            if is_restart_lost_event(event) {
                let matched: Vec<(LosslessString, LosslessString)> = next
                    .status
                    .undelivered_notifications
                    .iter()
                    .filter(|(_, notice)| {
                        notice.task_session_id == event.aggregate_id
                            && restart_lost_id(&notice.task_session_id, notice.revision) == event.id
                    })
                    .map(|(nid, notice)| (nid.clone(), notice.parent_id.clone()))
                    .collect();
                if !matched.is_empty() {
                    let status = Arc::make_mut(&mut next.status);
                    for (nid, parent_id) in matched {
                        status.lost_notifications.insert(nid, parent_id);
                    }
                    lost_sessions_dirty = true;
                }
            }

            let Some(event_type) = event.type_.as_str() else {
                continue;
            };
            if self.support.group && Boards::tracks(event_type) {
                next.boards.observe(event);
                continue;
            }
            if !next.sessions.by_id.contains_key(&event.aggregate_id) {
                continue;
            }
            if review_fold::is_review_event(event_type)
                && let Ok(session_id) = session::Id::new(event.aggregate_id.clone())
            {
                review_events.entry(session_id).or_default().push(event);
            } else if event_type == COMPLETED {
                if !next.completed.contains(&event.aggregate_id) {
                    Arc::make_mut(&mut next.completed).insert(event.aggregate_id.clone());
                }
            } else if event_type == EXECUTION_STARTED || event_type == EXECUTION_FAILED {
                let existing_marker = next.status.execution_markers.get(&event.aggregate_id);
                let prev_started = existing_marker.map_or(-1, |m| m.last_started_seq);
                let new_started = if event_type == EXECUTION_STARTED {
                    prev_started.max(event.seq)
                } else {
                    prev_started
                };
                let marker_newer = existing_marker.is_none_or(|current| event.seq > current.seq);
                if marker_newer || new_started != prev_started {
                    let updated = if marker_newer {
                        ExecutionMarker {
                            seq: event.seq,
                            created: event.created,
                            id: event.id.clone(),
                            failed: event_type == EXECUTION_FAILED,
                            last_started_seq: new_started,
                        }
                    } else {
                        let mut marker = existing_marker.expect("marker exists").clone();
                        marker.last_started_seq = new_started;
                        marker
                    };
                    Arc::make_mut(&mut next.status)
                        .execution_markers
                        .insert(event.aggregate_id.clone(), updated);
                    if marker_newer
                        && let Some(root) = next.sessions.root_by_id.get(&event.aggregate_id)
                    {
                        roots_for_failed_recompute.insert(root.clone());
                    }
                    if new_started != prev_started
                        && next
                            .status
                            .lost_shells_by_session
                            .contains_key(&event.aggregate_id)
                    {
                        lost_shell_sids_dirty.insert(event.aggregate_id.clone());
                    }
                }
            }
        }

        for (session_id, events) in review_events {
            let sid = session_id.as_lossless();
            let reviews = Arc::make_mut(&mut next.reviews);
            let previous = reviews.reviews_by_session.get(sid).cloned();
            let mut items = previous
                .as_ref()
                .map(|old| old.items.clone())
                .unwrap_or_default();
            let mut last = previous.as_ref().map_or(-1, |old| old.last_seq);
            for event in events {
                if event.seq > last {
                    review_fold::apply(&mut items, &session_id, event);
                    last = event.seq;
                }
            }
            let updated = SessionReviews::from_items(items, last);
            reviews
                .reviews_by_session
                .insert(sid.clone(), Arc::new(updated));
            let root = next.sessions.root_by_id.get(sid);
            reviews.sync_session(&next.sessions, sid, root, previous.as_deref());
        }

        if !task_keys.is_empty() && self.support.task {
            let db_snap = db_snap.as_ref().expect("db snapshot opened for key lookup");
            for raw_key in task_keys {
                let Some(sid) = decode_string_key(&raw_key) else {
                    continue;
                };
                let row = skip::get::<TaskTable>(db_snap, &raw_key, STAGE)?;
                if let Some(task) = &row {
                    let put = next.tasks.put(
                        task,
                        next.sessions.by_id.get(&sid),
                        next.reviews.items(&sid),
                    );
                    skip::usable(put, STAGE, &skip::item(&raw_key), skip::UNUSABLE)?;
                } else {
                    next.tasks.remove(&sid);
                }
                let terminal = is_terminal_task(row.as_ref());
                match row {
                    Some(task) if is_active_task(&task) => {
                        Arc::make_mut(&mut next.status).active_tasks.insert(
                            sid.clone(),
                            ActiveTask {
                                session_id: task.session_id,
                                parent_id: task.parent_id,
                                state: task.state,
                            },
                        );
                        durable_outstanding_dirty = true;
                    }
                    _ => {
                        if next.status.active_tasks.contains_key(&sid) {
                            Arc::make_mut(&mut next.status).active_tasks.remove(&sid);
                            durable_outstanding_dirty = true;
                        }
                    }
                }
                if let Some(shell_ids) = next.status.lost_shells_by_session.get(&sid) {
                    let shell_ids: Vec<LosslessString> = shell_ids.iter().cloned().collect();
                    let status = Arc::make_mut(&mut next.status);
                    for shell_id in shell_ids {
                        if let Some(rec) = status.lost_shell_records.get_mut(&shell_id) {
                            rec.task_terminal = terminal;
                        }
                    }
                    lost_shell_sids_dirty.insert(sid);
                }
            }
        }

        drop(db_snap);
        if !roots_for_failed_recompute.is_empty() {
            let status = Arc::make_mut(&mut next.status);
            for root in &roots_for_failed_recompute {
                status.recompute_failed_root(&next.sessions, root);
            }
        }

        if !lost_shell_sids_dirty.is_empty() {
            let status = Arc::make_mut(&mut next.status);
            for sid in &lost_shell_sids_dirty {
                if status.reevaluate_lost_shells_for_session(&next.sessions, sid) {
                    lost_sessions_dirty = true;
                }
            }
        }

        if lost_sessions_dirty {
            Arc::make_mut(&mut next.status).recompute_lost_sessions();
        }

        if durable_outstanding_dirty {
            Arc::make_mut(&mut next.status).recompute_durable_outstanding(&next.sessions);
        }

        let recompute = roots_changed
            || !Arc::ptr_eq(&existing.status, &next.status)
            || !Arc::ptr_eq(&existing.reviews, &next.reviews)
            || active_time_changed.iter().any(|sid| {
                existing.activity.running.contains(sid)
                    || existing.activity.running_roots.contains(sid)
                    || existing.activity.waiting_roots.contains(sid)
            });
        let live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
        self.publish(&live, Some(&existing), next, touched, recompute);
        Ok(())
    }
}

fn next_boot_epoch() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let seq = COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    nanos.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(seq)
}

fn is_indexed_event(event: &Event) -> bool {
    if is_restart_lost_event(event) {
        return true;
    }
    let Some(event_type) = event.type_.as_str() else {
        return false;
    };
    Boards::tracks(event_type)
        || review_fold::is_review_event(event_type)
        || event_type == EXECUTION_STARTED
        || event_type == EXECUTION_FAILED
        || event_type == COMPLETED
}

fn is_restart_lost_event(event: &Event) -> bool {
    event
        .id
        .as_str()
        .is_some_and(|id| id.starts_with(RESTART_LOST_PREFIX))
}

fn restart_lost_id(task_session_id: &LosslessString, revision: i64) -> LosslessString {
    format!(
        "{RESTART_LOST_PREFIX}{}_{revision}",
        lossless_text(task_session_id)
    )
    .into()
}

fn is_active_task(task: &Task) -> bool {
    ACTIVE_TASKS
        .iter()
        .any(|state| task.state.as_str() == Some(*state))
}

fn is_terminal_task(task: Option<&Task>) -> bool {
    task.is_some_and(|task| {
        matches!(
            task.state.as_str(),
            Some("completed" | "failed" | "cancelled" | "lost")
        )
    })
}

fn load_undelivered_notifications(
    snapshot: &Snapshot,
    check_events: bool,
    status: &mut StatusPartition,
) -> Result<(), Error> {
    let prefix = tuple_key(&[KeyPart::I64(0)]);
    let mut after = None;
    loop {
        let page = skip::index_page::<NotificationTable>(
            snapshot,
            "session_task_notification_delivery_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: after.as_ref(),
                limit: PAGE,
            },
            STAGE,
        )?;
        journal::read_rows(page.records.len());
        status.incomplete_ownership |= page.skipped > 0;
        for notice in page.records {
            let is_lost = check_events
                && skip::get::<EventTable>(
                    snapshot,
                    &key(&restart_lost_id(&notice.task_session_id, notice.revision)),
                    STAGE,
                )?
                .is_some();
            if is_lost {
                status
                    .lost_notifications
                    .insert(notice.id.clone(), notice.parent_id.clone());
            }
            status.notify(
                notice.id,
                UndeliveredNotification {
                    parent_id: notice.parent_id,
                    task_session_id: notice.task_session_id,
                    revision: notice.revision,
                },
            );
        }
        let Some(next) = page.next else {
            return Ok(());
        };
        after = Some(next);
    }
}

fn latest_execution_marker(
    snapshot: &Snapshot,
    session_id: &LosslessString,
) -> Result<Option<ExecutionMarker>, Error> {
    let started = latest_event(snapshot, session_id, EXECUTION_STARTED)?;
    let failed = latest_event(snapshot, session_id, EXECUTION_FAILED)?;
    let last_started_seq = started.as_ref().map_or(-1, |event| event.seq);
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
        last_started_seq,
    }))
}

fn latest_event(
    snapshot: &Snapshot,
    session_id: &LosslessString,
    type_: &str,
) -> Result<Option<Event>, Error> {
    let prefix = tuple_key(&[KeyPart::String(session_id), KeyPart::String(&type_.into())]);
    let mut after = None;
    loop {
        let mut page = skip::index_page::<EventTable>(
            snapshot,
            "event_aggregate_type_seq_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Descending,
                after: after.as_ref(),
                limit: 1,
            },
            STAGE,
        )?;
        let (Some(next), true) = (page.next, page.records.is_empty()) else {
            return Ok(page.records.pop());
        };
        after = Some(next);
    }
}

fn ownership_row<T: TableSpec>(
    snapshot: &Snapshot,
    key: &[u8],
    status: &mut Arc<StatusPartition>,
) -> Result<Option<T::Record>, Error> {
    match snapshot.get::<T>(key) {
        Err(error) if !error.stops_start() => {
            skip::report(STAGE, &skip::item(key), skip::UNREADABLE);
            Arc::make_mut(status).incomplete_ownership = true;
            Ok(None)
        }
        result => result,
    }
}

fn visit<T: TableSpec>(
    snapshot: &Snapshot,
    mut visit: impl FnMut(T::Record) -> Result<(), Error>,
) -> Result<bool, Error> {
    let mut after: Option<Vec<u8>> = None;
    let mut complete = true;
    loop {
        let page = skip::page::<T>(snapshot, after.as_deref(), PAGE, STAGE)?;
        complete &= page.skipped == 0;
        let read = page.records.len();
        for row in page.records {
            let item = skip::item(&T::primary_key(&row));
            match visit(row) {
                Ok(()) => {}
                Err(error) if error.stops_start() => return Err(error),
                Err(_) => {
                    complete = false;
                    skip::report(STAGE, &item, skip::UNUSABLE);
                }
            }
        }
        journal::read_rows(read);
        let Some(next) = page.next else {
            return Ok(complete);
        };
        after = Some(next);
    }
}

pub(super) fn decode_string_key(bytes: &[u8]) -> Option<LosslessString> {
    let mut rest = bytes.strip_prefix(&[4])?;
    let mut raw = Vec::new();
    loop {
        let (&byte, tail) = rest.split_first()?;
        rest = tail;
        if byte != 0 {
            raw.push(byte);
            continue;
        }
        let (&escaped, tail) = rest.split_first()?;
        rest = tail;
        match escaped {
            0 => break,
            255 => raw.push(0),
            _ => return None,
        }
    }
    if !rest.is_empty() || !raw.len().is_multiple_of(2) {
        return None;
    }
    let units = raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|chunk| u16::from_be_bytes(*chunk))
        .collect::<Vec<_>>();
    Some(LosslessString::from_utf16(units))
}

fn insert_scope_order<K: Ord + Clone>(
    map: &mut CowBTreeMap<K, ScopeOrders>,
    scope: K,
    entry: &SessionEntry,
) {
    if let Some(orders) = map.get_mut(&scope) {
        orders.insert(entry);
    } else {
        let mut orders = ScopeOrders::default();
        orders.insert(entry);
        map.insert(scope, orders);
    }
}

fn remove_scope_order<K: Ord + Clone>(
    map: &mut CowBTreeMap<K, ScopeOrders>,
    scope: &K,
    entry: &SessionEntry,
) {
    let empty = if let Some(orders) = map.get_mut(scope) {
        orders.remove(entry);
        orders.is_empty()
    } else {
        return;
    };
    if empty {
        map.remove(scope);
    }
}

fn insert_into_cow_set_map<K: Ord + Clone>(
    map: &mut CowBTreeMap<LosslessString, CowBTreeSet<K>>,
    bucket: LosslessString,
    key: K,
) {
    if let Some(set) = map.get_mut(&bucket) {
        set.insert(key);
    } else {
        let mut set = CowBTreeSet::new();
        set.insert(key);
        map.insert(bucket, set);
    }
}

fn remove_from_cow_set_map(
    map: &mut CowBTreeMap<LosslessString, CowBTreeSet<LosslessString>>,
    bucket: &LosslessString,
    id: &LosslessString,
) {
    let empty = if let Some(set) = map.get_mut(bucket) {
        set.remove(id);
        set.is_empty()
    } else {
        return;
    };
    if empty {
        map.remove(bucket);
    }
}

fn insert_ancestors_cow(
    sessions: &SessionsPartition,
    id: LosslessString,
    out: &mut CowBTreeSet<LosslessString>,
) {
    let mut current = id;
    while out.insert(current.clone()) {
        match sessions
            .by_id
            .get(&current)
            .and_then(|entry| entry.info.parent_id.as_ref())
        {
            Some(parent) => current = parent.as_lossless().clone(),
            None => break,
        }
    }
}

fn entry_matches_list_query(
    entry: &SessionEntry,
    query: &Query,
    pattern: Option<&LikePattern>,
) -> bool {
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
        && pattern.is_none_or(|pattern| pattern.matches(&entry.title_text))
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
        session::{NewEvent, Notification},
    };

    fn new_store() -> Store {
        new_store_with_options(Options::core())
    }

    fn new_store_with_options(options: Options) -> Store {
        let store = Store::disposable(
            options,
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
                )?;
                ProjectTable::insert(
                    tx,
                    &Project {
                        id: "prj_other".into(),
                        worktree: "/work/other".into(),
                        vcs: None,
                        name: Some("other".into()),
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

    fn create_event_in(
        id: &str,
        project: &str,
        directory: &str,
        parent: Option<&str>,
        title: &str,
        created: i64,
    ) -> NewEvent {
        let mut data = ObjectEncoder::new()
            .field("sessionID", id)
            .field("projectID", project)
            .field(
                "location",
                &ObjectEncoder::new().field("directory", directory).finish(),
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

    fn create_event(id: &str, parent: Option<&str>, title: &str, created: i64) -> NewEvent {
        create_event_in(id, "prj_idx", "/work/idx", parent, title, created)
    }

    #[test]
    fn decode_string_key_roundtrips_ascii_empty_null_and_surrogates() {
        let cases = vec![
            LosslessString::from(""),
            LosslessString::from("ses_abc_123"),
            LosslessString::from("with\0null\0bytes"),
            LosslessString::from("emoji 🚀 café"),
            LosslessString::from_utf16(vec![0x0061, 0xD800, 0x0062]),
        ];
        for original in cases {
            let encoded = key(&original);
            let decoded = decode_string_key(&encoded).expect("valid string key");
            assert_eq!(decoded, original);
        }
        assert!(decode_string_key(&[]).is_none());
        assert!(decode_string_key(&[2, 0, 0]).is_none());
    }

    #[compio::test]
    async fn read_your_writes_and_shared_index_across_services() {
        let store = new_store();
        let service_a = Service::new(store.client());
        let service_b = Service::new(store.client());

        let initial = service_a.index_snapshot().unwrap();
        assert!(initial.sessions.by_id.is_empty());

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
                        assert_eq!(
                            snap.sessions.by_id.len(),
                            snap.orders.global.by_updated.len()
                        );
                        assert_eq!(
                            snap.sessions
                                .by_id
                                .values()
                                .filter(|entry| entry.pinned.is_some())
                                .count(),
                            snap.orders.global.by_pinned.len()
                        );
                        assert_eq!(
                            snap.sessions.by_id.len(),
                            snap.orders.global.by_active_time.len()
                        );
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
        assert_eq!(service.index_snapshot().unwrap().sessions.by_id.len(), 17);
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn execution_marker_only_mutates_status_partition_and_preserves_siblings() {
        let store = new_store();
        let service = Service::new(store.client());
        service
            .create(create_event("ses_part_1", None, "Partitioned", 100))
            .await
            .unwrap();
        let before = service.index_snapshot().unwrap();

        store
            .submit(|tx| {
                ycoding_store::session::append(
                    tx,
                    &NewEvent {
                        id: "evt_exec_fail_1".into(),
                        aggregate_id: "ses_part_1".into(),
                        created: 110,
                        type_: EXECUTION_FAILED.into(),
                        data: ObjectEncoder::new()
                            .field("sessionID", "ses_part_1")
                            .field(
                                "error",
                                &ObjectEncoder::new()
                                    .field("type", "interrupted")
                                    .field("message", "stopped")
                                    .finish(),
                            )
                            .finish(),
                    },
                    None,
                )?;
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        let after = service.index_snapshot().unwrap();

        assert!(Arc::ptr_eq(&before.sessions, &after.sessions));
        assert!(Arc::ptr_eq(&before.orders, &after.orders));
        assert!(Arc::ptr_eq(&before.reviews, &after.reviews));
        assert!(Arc::ptr_eq(&before.revisions, &after.revisions));
        assert!(!Arc::ptr_eq(&before.status, &after.status));
        assert!(after.status.failed_roots.contains(&"ses_part_1".into()));

        service
            .publish(NewEvent {
                id: "evt_exec_start_2".into(),
                aggregate_id: "ses_part_1".into(),
                created: 120,
                type_: EXECUTION_STARTED.into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_part_1")
                    .finish(),
            })
            .await
            .unwrap();
        let cleared = service.index_snapshot().unwrap();
        assert!(Arc::ptr_eq(&after.sessions, &cleared.sessions));
        assert!(Arc::ptr_eq(&after.orders, &cleared.orders));
        assert!(!cleared.status.failed_roots.contains(&"ses_part_1".into()));
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn lost_shells_and_notifications_update_incrementally() {
        let store = new_store();
        let service = Service::new(store.client());
        service
            .create(create_event("ses_lost_root", None, "Lost Root", 100))
            .await
            .unwrap();
        service
            .create(create_event(
                "ses_lost_child",
                Some("ses_lost_root"),
                "Lost Child",
                105,
            ))
            .await
            .unwrap();

        store
            .submit(|tx| {
                ShellTable::insert(
                    tx,
                    &Shell {
                        id: "shl_lost_1".into(),
                        session_id: Some("ses_lost_root".into()),
                        pid: 4242,
                        process_started: None,
                        owner_pid: 99,
                        owner_started: "old".into(),
                        notice_pending: 1,
                        time_created: 100,
                        time_lost: Some(110),
                        start_seq: 0,
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();
        let snap = service.index_snapshot().unwrap();
        assert!(snap.status.lost_shells.contains_key(&"shl_lost_1".into()));
        assert!(snap.status.lost_sessions.contains(&"ses_lost_root".into()));

        service
            .publish(NewEvent {
                id: "evt_start_after_loss".into(),
                aggregate_id: "ses_lost_root".into(),
                created: 130,
                type_: EXECUTION_STARTED.into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_lost_root")
                    .finish(),
            })
            .await
            .unwrap();
        let snap = service.index_snapshot().unwrap();
        assert!(!snap.status.lost_shells.contains_key(&"shl_lost_1".into()));
        assert!(!snap.status.lost_sessions.contains(&"ses_lost_root".into()));

        let model_doc =
            ycoding_store::session::Document::from_domain(&ycoding_schema::model::Ref {
                provider_id: ycoding_schema::provider::Id("openai".into()),
                id: "gpt-5".into(),
                variant: None,
                profile: None,
            })
            .unwrap();
        let source_doc = ycoding_store::session::Document::from_domain(
            &ycoding_schema::tool_invocation::Source::External(
                ycoding_schema::tool_invocation::ExternalSource {
                    invocation_id: "inv_1".into(),
                },
            ),
        )
        .unwrap();
        store
            .submit(move |tx| {
                TaskTable::insert(
                    tx,
                    &Task {
                        session_id: "ses_lost_child".into(),
                        parent_id: "ses_lost_root".into(),
                        parent_assistant_message_id: None,
                        tool_call_id: None,
                        source: Some(source_doc),
                        invocation_id: Some("inv_1".into()),
                        input_id: "msg_child_1".into(),
                        description: "child".into(),
                        agent: "explore".into(),
                        model: model_doc,
                        prompt_digest: "0".repeat(64).into(),
                        background: 1,
                        delivery: "steer".into(),
                        state: "lost".into(),
                        progress: None,
                        progress_time: None,
                        question_id: None,
                        question: None,
                        question_data: None,
                        question_time: None,
                        attempt_started: 1,
                        owner_pid: None,
                        owner_started: None,
                        revision: 2,
                        time_created: 105,
                        time_updated: 140,
                        usage_anchor: None,
                    },
                )?;
                ycoding_store::session::append(
                    tx,
                    &NewEvent {
                        id: "evt_task_restart_lost_ses_lost_child_2".into(),
                        aggregate_id: "ses_lost_child".into(),
                        created: 140,
                        type_: "session.task.updated.1".into(),
                        data: ObjectEncoder::new()
                            .field("sessionID", "ses_lost_child")
                            .finish(),
                    },
                    None,
                )?;
                NotificationTable::insert(
                    tx,
                    &Notification {
                        id: "ntf_lost_1".into(),
                        task_session_id: "ses_lost_child".into(),
                        parent_id: "ses_lost_root".into(),
                        type_: "lost".into(),
                        revision: 2,
                        excerpt: None,
                        delivered: 0,
                        time_created: 140,
                        time_delivered: None,
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();
        let snap = service.index_snapshot().unwrap();
        assert!(
            snap.status
                .lost_notifications
                .contains_key(&"ntf_lost_1".into())
        );
        assert!(snap.status.lost_sessions.contains(&"ses_lost_root".into()));

        store
            .submit(|tx| {
                let mut notice = tx
                    .get::<NotificationTable>(&key(&"ntf_lost_1".into()))?
                    .unwrap();
                notice.delivered = 1;
                notice.time_delivered = Some(150);
                NotificationTable::put(tx, &notice)
            })
            .unwrap()
            .await
            .unwrap();
        let snap = service.index_snapshot().unwrap();
        assert!(snap.status.lost_notifications.is_empty());
        assert!(!snap.status.lost_sessions.contains(&"ses_lost_root".into()));
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn scoped_list_and_scope_revision_pruning() {
        let store = new_store();
        let service = Service::new(store.client());

        service
            .create(create_event_in(
                "ses_p1_a",
                "prj_idx",
                "/work/idx",
                None,
                "Alpha Item",
                100,
            ))
            .await
            .unwrap();
        service
            .create(create_event_in(
                "ses_p2_a",
                "prj_other",
                "/work/other",
                None,
                "Other Item",
                200,
            ))
            .await
            .unwrap();

        let p2_only = service
            .list(&Query {
                scope: Scope::Project("prj_other".into()),
                search: Some("other".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(p2_only.len(), 1);
        assert_eq!(p2_only[0].id.as_lossless().as_str(), Some("ses_p2_a"));

        let snap = service.index_snapshot().unwrap();
        let p1_rev = snap.project_active_revision(&"prj_idx".into());
        assert!(snap.project_active_revision(&"prj_other".into()) > 0);

        service
            .remove(&session::Id::new("ses_p2_a").unwrap())
            .await
            .unwrap();
        let after = service.index_snapshot().unwrap();
        assert_eq!(after.project_active_revision(&"prj_idx".into()), p1_rev);
        assert_eq!(after.project_active_revision(&"prj_other".into()), 0);
        assert!(
            !after
                .revisions
                .project_active_revision
                .contains_key(&"prj_other".into())
        );
        assert!(!after.orders.by_project.contains_key(&"prj_other".into()));
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn isolation_degraded_session_backlog_widens_by_bytes_without_losing_the_last_commit() {
        let store = new_store();
        let service = Service::new(store.client());
        service
            .create(create_event("ses_pressure", None, "Before", 1))
            .await
            .unwrap();
        service.pipeline.sync().await.unwrap();
        let client = store.client();
        let index = SessionIndex::for_client(&client);
        index.degrade(&Error::SnapshotLimit);
        let mut guard = index.state.lock().unwrap();
        index.hydrate_locked(&mut guard, &client).unwrap();
        let suffix = "x".repeat(1500);
        let overflow = {
            let mut backlog = index.backlog.lock().unwrap();
            for n in 0..1024 {
                let raw = key(&format!("ses_{n}_{suffix}").into());
                backlog.record(&[(SessionTable::NAME, raw)], &[]);
            }
            let retained: usize = backlog.keys.iter().map(|(_, key)| key.len()).sum();
            (backlog.overflowed, retained)
        };
        store
            .submit(|tx| {
                let mut row = tx
                    .get::<SessionTable>(&key(&"ses_pressure".into()))?
                    .unwrap();
                row.title = "Last".into();
                SessionTable::put(tx, &row)
            })
            .unwrap()
            .wait()
            .unwrap();
        assert!(matches!(index.snapshot(), Err(error) if is_recovering(&error)));
        index.catch_up_locked(&mut guard, &client).unwrap();
        drop(guard);
        assert_eq!(
            index
                .snapshot()
                .unwrap()
                .get(&"ses_pressure".into())
                .unwrap()
                .title_text,
            "Last"
        );
        assert_eq!(
            overflow,
            (true, 0),
            "retained a byte-unbounded recovery suffix"
        );
    }

    #[compio::test]
    async fn degraded_projection_serves_no_stale_reads_and_recovery_keeps_commits() {
        let store = new_store_with_options(Options {
            cache_bytes: 1024 * 1024,
            queue_capacity: 16,
            max_snapshots: 1,
        });
        let service = Service::new(store.client());
        let a = session::Id::new("ses_fault_a").unwrap();
        service
            .create(create_event("ses_fault_a", None, "Before", 100))
            .await
            .unwrap();
        let healthy = service.index_snapshot().unwrap().revision;
        let retitle = |title: &'static str, time: i64| {
            store
                .submit(move |tx| {
                    let mut row = tx
                        .get::<SessionTable>(&key(&"ses_fault_a".into()))?
                        .unwrap();
                    row.title = title.into();
                    row.time_updated = time;
                    SessionTable::put(tx, &row)
                })
                .unwrap()
        };

        service.pipeline.sync().await.unwrap();
        // Holding the only snapshot makes applying the next commit fail.
        let held = store.snapshot().unwrap();
        retitle("During", 200).await.unwrap();
        assert!(service.index_is_degraded());
        assert!(
            service.index_snapshot().is_err(),
            "a degraded index served its last published snapshot as current"
        );
        assert!(service.list(&Query::default()).is_err());
        assert!(
            service
                .get_cached(&a)
                .map_or(true, |entry| entry.unwrap().title_text != "Before"),
            "a point lookup returned the stale entry"
        );
        drop(held);
        assert_eq!(
            service.get_cached(&a).unwrap().unwrap().title_text,
            "During"
        );

        service.pipeline.sync().await.unwrap();
        let index = SessionIndex::for_client(&store.client());
        let staged = index.recovery_snapshot(&store.client()).unwrap();
        assert_eq!(store.active_snapshots(), 1);
        assert_eq!(
            service.get_cached(&a).unwrap().unwrap().title_text,
            "During"
        );
        // Commits while degraded stay durable and survive recovery.
        retitle("Again", 300).await.unwrap();
        assert!(matches!(service.get_cached(&a), Err(Error::SnapshotLimit)));
        drop(staged);
        service.pipeline.sync().await.unwrap();
        assert!(service.index_is_degraded());
        assert!(service.recover_index_if_needed().unwrap());
        assert!(!service.index_is_degraded());
        let recovered = service.index_snapshot().unwrap();
        assert!(recovered.revision > healthy);
        assert_eq!(recovered.get(a.as_lossless()).unwrap().title_text, "Again");
        drop(recovered);
        assert!(!service.recover_index_if_needed().unwrap());

        service
            .create(create_event("ses_fault_c", None, "After", 400))
            .await
            .unwrap();
        assert!(!service.index_is_degraded());
        assert!(
            service
                .index_snapshot()
                .unwrap()
                .get(&"ses_fault_c".into())
                .is_some()
        );
        store.shutdown().unwrap();
    }

    #[test]
    fn observer_retirement_releases_index_callbacks_before_the_next_failure() {
        let store = new_store();
        let index = SessionIndex::for_client(&store);
        for _ in 0..64 {
            let capture = Arc::new(AtomicU64::new(0));
            let seen = capture.clone();
            let lease = index.on_degraded(move || {
                seen.fetch_add(1, AtomicOrdering::Relaxed);
                true
            });
            assert_eq!(Arc::strong_count(&capture), 2);
            drop(lease);
            assert_eq!(
                Arc::strong_count(&capture),
                1,
                "retired index callback retained"
            );
            assert!(index.degraded_observers.lock().unwrap().is_empty());
            assert_eq!(capture.load(AtomicOrdering::Relaxed), 0);
        }
        drop(index);
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn degradation_wakes_recovery_and_commits_during_rebuild_are_caught_up() {
        let store = new_store_with_options(Options {
            cache_bytes: 1024 * 1024,
            queue_capacity: 16,
            max_snapshots: 1,
        });
        let service = Service::new(store.client());
        let index = SessionIndex::for_client(&store.client());
        let wakes = Arc::new(AtomicU64::new(0));
        let counter = wakes.clone();
        let _recovery = index.on_degraded(move || {
            counter.fetch_add(1, AtomicOrdering::Relaxed);
            true
        });
        service
            .create(create_event("ses_race_a", None, "Before", 100))
            .await
            .unwrap();
        assert_eq!(wakes.load(AtomicOrdering::Relaxed), 0);
        let retitle = |title: &'static str, time: i64| {
            store
                .submit(move |tx| {
                    let mut row = tx.get::<SessionTable>(&key(&"ses_race_a".into()))?.unwrap();
                    row.title = title.into();
                    row.time_updated = time;
                    SessionTable::put(tx, &row)
                })
                .unwrap()
        };

        service.pipeline.sync().await.unwrap();
        let held = store.snapshot().unwrap();
        retitle("During", 200).await.unwrap();
        assert_eq!(
            wakes.load(AtomicOrdering::Relaxed),
            1,
            "degradation must wake the recovery workflow before the write settles"
        );
        assert!(matches!(service.index_snapshot(), Err(error) if is_recovering(&error)));
        assert!(matches!(service.list(&Query::default()), Err(error) if is_recovering(&error)));
        drop(held);
        retitle("Degraded", 300).await.unwrap();
        service.pipeline.sync().await.unwrap();
        assert_eq!(wakes.load(AtomicOrdering::Relaxed), 1);

        // Recovery rebuilds from a snapshot; a commit lands before it publishes.
        let client = store.client();
        {
            let mut guard = index.state.lock().unwrap();
            *index.backlog.lock().unwrap() = Backlog::default();
            index.hydrate_locked(&mut guard, &client).unwrap();
            assert_eq!(client.active_snapshots(), 0);
            for time in 400..432 {
                retitle("Raced", time).wait().unwrap();
                assert!(index.is_degraded());
                assert_eq!(client.active_snapshots(), 0);
            }
            index.catch_up_locked(&mut guard, &client).unwrap();
            assert_eq!(client.active_snapshots(), 0);
        }

        assert!(!index.is_degraded());
        service.pipeline.sync().await.unwrap();
        assert_eq!(client.active_snapshots(), 0);
        assert_eq!(
            index
                .snapshot()
                .unwrap()
                .get(&"ses_race_a".into())
                .unwrap()
                .updated,
            431
        );
        assert_eq!(
            index
                .snapshot()
                .unwrap()
                .get(&"ses_race_a".into())
                .unwrap()
                .title_text,
            "Raced"
        );
        let late = Arc::new(AtomicU64::new(0));
        let observed = late.clone();
        let _late = index.on_degraded(move || {
            observed.fetch_add(1, AtomicOrdering::Relaxed);
            false
        });
        assert_eq!(late.load(AtomicOrdering::Relaxed), 0);
        drop(index);
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn a_closed_or_fenced_store_is_unavailable_not_absent() {
        for fence in [true, false] {
            let store = new_store();
            let service = Service::new(store.client());
            service
                .create(create_event("ses_kept", None, "Kept", 100))
                .await
                .unwrap();
            let kept = session::Id::new("ses_kept").unwrap();
            let unknown = session::Id::new("ses_unknown").unwrap();
            assert!(service.get(&kept).unwrap().is_some());
            assert!(service.get(&unknown).unwrap().is_none());
            let open = if fence {
                let failure = store
                    .submit(|_| -> Result<(), Error> { panic!("synthetic writer failure") })
                    .unwrap()
                    .wait();
                assert!(matches!(failure, Err(Error::WriterPanicked)));
                Some(store)
            } else {
                store.shutdown().unwrap();
                None
            };
            let unavailable = |error: &Error| {
                if fence {
                    matches!(error, Error::WriterFenced)
                } else {
                    matches!(error, Error::Closed)
                }
            };
            for id in [&kept, &unknown] {
                let read = service.get(id);
                assert!(read.as_ref().is_err_and(unavailable), "{read:?}");
            }
            assert!(
                service
                    .index_snapshot()
                    .is_err_and(|error| unavailable(&error))
            );
            assert!(
                service
                    .list(&Query::default())
                    .is_err_and(|error| unavailable(&error))
            );
            if let Some(store) = open {
                store.shutdown().unwrap();
            }
        }
    }

    #[compio::test]
    async fn live_sources_reclassify_prepared_activity_and_scope_revisions() {
        let store = new_store();
        let service = Service::new(store.client());
        for (id, project, directory, parent, created) in [
            ("ses_live_root", "prj_idx", "/work/idx", None, 100),
            (
                "ses_live_child",
                "prj_idx",
                "/work/idx",
                Some("ses_live_root"),
                200,
            ),
            ("ses_live_other", "prj_other", "/work/other", None, 300),
        ] {
            service
                .create(create_event_in(id, project, directory, parent, id, created))
                .await
                .unwrap();
        }
        let root = LosslessString::from("ses_live_root");
        let child = LosslessString::from("ses_live_child");
        let other = LosslessString::from("ses_live_other");
        let project = LosslessString::from("prj_idx");
        let unrelated = LosslessString::from("prj_other");
        let before = service.index_snapshot().unwrap();
        assert!(before.activity.running.is_empty());

        let running = service.live_source(Live::Running);
        running.publish(BTreeSet::from([child.clone()]));
        let started = service.index_snapshot().unwrap();
        assert!(started.revision > before.revision);
        assert!(started.active_order_revision > before.active_order_revision);
        assert!(
            started.project_active_revision(&project) > before.project_active_revision(&project)
        );
        assert_eq!(
            started.project_active_revision(&unrelated),
            before.project_active_revision(&unrelated)
        );
        assert!(started.activity.running.contains(&child));
        assert!(started.activity.running.contains(&root));
        assert!(started.activity.owed.contains(&root));
        assert!(started.activity.running_roots.contains(&root));
        let active_child = started.get(&child).unwrap().active_time_key();
        assert_eq!(started.activity.running_children_by_active.len(), 1);
        assert_eq!(
            started.activity.running_children_by_active.first(),
            Some(&active_child)
        );
        assert_eq!(
            started
                .activity
                .running_children_by_parent
                .get(&root)
                .unwrap()
                .first(),
            Some(&active_child)
        );
        assert_eq!(
            started
                .activity
                .running_roots_by_active
                .iter()
                .map(|key| key.id().clone())
                .collect::<Vec<_>>(),
            vec![root.clone()]
        );
        assert!(started.activity.waiting_roots.is_empty());

        running.publish(BTreeSet::from([child.clone()]));
        assert_eq!(service.index_snapshot().unwrap().revision, started.revision);

        let waiting = service.live_source(Live::Waiting);
        waiting.publish(BTreeSet::from([other.clone()]));
        let asked = service.index_snapshot().unwrap();
        assert!(asked.activity.waiting_roots.contains(&other));
        assert!(
            asked.project_active_revision(&unrelated) > started.project_active_revision(&unrelated)
        );
        assert_eq!(
            asked.project_active_revision(&project),
            started.project_active_revision(&project)
        );

        service
            .create(create_event_in(
                "ses_live_late",
                "prj_idx",
                "/work/idx",
                None,
                "late",
                400,
            ))
            .await
            .unwrap();
        let committed = service.index_snapshot().unwrap();
        assert!(committed.activity.running_roots.contains(&root));
        assert!(committed.activity.waiting_roots.contains(&other));

        drop(running);
        drop(waiting);
        let settled = service.index_snapshot().unwrap();
        assert!(settled.activity.running.is_empty());
        assert!(settled.activity.running_children_by_active.is_empty());
        assert!(settled.activity.running_children_by_parent.is_empty());
        assert!(settled.activity.owed.is_empty());
        assert!(settled.activity.waiting_roots.is_empty());
        assert!(
            settled.project_active_revision(&project) > committed.project_active_revision(&project)
        );
        assert!(
            settled.project_active_revision(&unrelated)
                > committed.project_active_revision(&unrelated)
        );
        drop((before, started, asked, committed, settled));
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn tracked_writes_republish_their_live_set() {
        let store = new_store();
        let service = Service::new(store.client());
        service
            .create(create_event("ses_tracked", None, "tracked", 100))
            .await
            .unwrap();
        let root = LosslessString::from("ses_tracked");
        let pending = super::super::activity::Tracked::new(BTreeSet::<LosslessString>::new());
        let source = service.live_source(Live::Waiting);
        pending.bind(move |sessions| source.publish(sessions.clone()));
        pending.lock().unwrap().insert(root.clone());
        let asked = service.index_snapshot().unwrap();
        assert!(asked.activity.waiting_roots.contains(&root));
        assert_eq!(pending.lock().unwrap().len(), 1);
        assert_eq!(service.index_snapshot().unwrap().revision, asked.revision);
        pending.lock().unwrap().remove(&root);
        assert!(
            service
                .index_snapshot()
                .unwrap()
                .activity
                .waiting_roots
                .is_empty()
        );
        drop((asked, pending));
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn weak_projection_observer_does_not_leak_session_index() {
        let store = new_store();
        let index = SessionIndex::for_client(&store.client());
        let first_epoch = index.snapshot().unwrap().boot_epoch;
        let weak = Arc::downgrade(&index);
        drop(index);
        assert!(weak.upgrade().is_none());

        let recreated = SessionIndex::for_client(&store.client());
        let second_epoch = recreated.snapshot().unwrap().boot_epoch;
        assert_ne!(first_epoch, second_epoch);
        drop(recreated);
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn sparse_pinned_and_deduplicated_normalized_directory_reduce_memberships() {
        let store = new_store();
        let service = Service::new(store.client());
        let dir = LosslessString::from("/tmp/cqrs-work");
        let alias = LosslessString::from("/tmp/cqrs-work/");
        service
            .create(create_event("ses_sp_seed", None, "seed", 10))
            .await
            .unwrap();
        store
            .submit({
                let dir = dir.clone();
                let alias = alias.clone();
                move |tx| {
                    let seed = tx
                        .get::<SessionTable>(&key(&"ses_sp_seed".into()))?
                        .unwrap();
                    tx.delete::<SessionTable>(&key(&"ses_sp_seed".into()))?;
                    for n in 0..250_i64 {
                        let mut row = seed.clone();
                        row.id = format!("ses_sp_{n:04}").into();
                        row.directory = dir.clone();
                        row.time_updated = 1000 + n;
                        row.time_pinned = (n < 3).then_some(500 + n);
                        SessionTable::insert(tx, &row)?;
                    }
                    let mut divergent = seed;
                    divergent.id = "ses_sp_alias".into();
                    divergent.directory = alias;
                    divergent.time_updated = 2000;
                    divergent.time_pinned = None;
                    SessionTable::insert(tx, &divergent)?;
                    Ok(())
                }
            })
            .unwrap()
            .await
            .unwrap();

        let with_alias = service.index_snapshot().unwrap();
        assert_eq!(with_alias.sessions.by_id.len(), 251);
        assert_eq!(
            with_alias.orders.global.by_pinned.len(),
            3,
            "by_pinned must be sparse and contain only pinned sessions"
        );
        assert_eq!(
            with_alias
                .scope_orders_for_normalized_directory(&dir)
                .map(ScopeOrders::len),
            Some(251)
        );
        let rev_before = with_alias.normalized_directory_active_revision(&dir);
        assert!(rev_before > 0);

        store
            .submit(|tx| {
                tx.delete::<SessionTable>(&key(&"ses_sp_alias".into()))?;
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();

        let without_alias = service.index_snapshot().unwrap();
        assert_eq!(without_alias.sessions.by_id.len(), 250);
        assert_eq!(without_alias.orders.global.by_pinned.len(), 3);
        assert!(
            without_alias.orders.by_normalized_directory.is_empty(),
            "identical raw and normalized directories must not duplicate ScopeOrders"
        );
        assert_eq!(
            without_alias
                .scope_orders_for_normalized_directory(&dir)
                .map(ScopeOrders::len),
            Some(250)
        );
        assert!(without_alias.normalized_directory_active_revision(&dir) > rev_before);
        drop((with_alias, without_alias));
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn retention_index_tracks_idle_roots_and_external_forks() {
        let store = new_store();
        let service = Service::new(store.client());
        service
            .create(create_event("ses_ret_old", None, "old", 100))
            .await
            .unwrap();
        service
            .create(create_event(
                "ses_ret_child",
                Some("ses_ret_old"),
                "child",
                110,
            ))
            .await
            .unwrap();
        service
            .create(create_event("ses_ret_new", None, "new", 500))
            .await
            .unwrap();
        store
            .submit(|tx| {
                let mut fork = tx
                    .get::<SessionTable>(&key(&"ses_ret_new".into()))?
                    .unwrap();
                fork.id = "ses_ret_fork".into();
                fork.fork_session_id = Some("ses_ret_child".into());
                fork.time_updated = 600;
                SessionTable::insert(tx, &fork)?;
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();

        let snap = service.index_snapshot().unwrap();
        assert_eq!(
            snap.idle_roots_before(300),
            vec![LosslessString::from("ses_ret_old")]
        );
        let family = snap.family_members(&LosslessString::from("ses_ret_old"));
        assert!(snap.has_external_fork(&family));
        assert!(!snap.has_external_fork(&[LosslessString::from("ses_ret_new")]));

        store
            .submit(|tx| {
                tx.delete::<SessionTable>(&key(&"ses_ret_fork".into()))?;
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        let after = service.index_snapshot().unwrap();
        assert!(!after.has_external_fork(&family));
        drop((snap, after));
        store.shutdown().unwrap();
    }

    fn temp_index_dir(name: &str) -> std::path::PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let seq = NEXT.fetch_add(1, AtomicOrdering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "ycoding-idx-journal-{name}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn seed_idx_project(store: &Store) {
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
    }

    #[compio::test]
    async fn durable_journal_replay_and_duplicate_idempotency_across_restart() {
        let dir = temp_index_dir("replay-idempotent");
        let file = dir.join("core.redb");
        let catalog = native::catalog(DatabaseKind::Core);

        {
            let store =
                Store::initialize(&file, Options::core(), catalog, Metadata::new([51; 16], 1))
                    .unwrap();
            seed_idx_project(&store);
            let client = store.client();
            let service = Service::new(client.clone());
            let index = SessionIndex::for_client(&client);

            service
                .create(create_event("ses_r_init", None, "Initial", 100))
                .await
                .unwrap();
            let baseline = index.sync_durable_journal(&client).unwrap();
            assert_eq!(baseline.rebuilt_partitions, journal::PARTITIONS);
            assert_eq!(baseline.build_epoch, 1);
            assert_eq!(index.durable_lag(&client).unwrap().total_pending, 0);

            service
                .create(create_event("ses_r_before", None, "Before Restart", 200))
                .await
                .unwrap();
            drop((service, index));
            store.shutdown().unwrap();
        }

        {
            let store = Store::open(&file, Options::core(), catalog).unwrap();
            let client = store.client();
            let service = Service::new(client.clone());
            let index = SessionIndex::for_client(&client);

            let lag_before = index.durable_lag(&client).unwrap();
            assert!(
                lag_before.uningested_facts > 0,
                "restart must see uningested durable business facts"
            );

            let replay = index.sync_durable_journal(&client).unwrap();
            assert!(replay.ingested_facts > 0);
            assert!(replay.applied >= 1);
            assert_eq!(replay.rebuilt_partitions, 0);
            assert_eq!(index.durable_lag(&client).unwrap().total_pending, 0);
            assert_eq!(index.durable_lag(&client).unwrap().uningested_facts, 0);

            let snap = service.index_snapshot().unwrap();
            assert_eq!(snap.sessions.by_id.len(), 2);
            assert_eq!(
                snap.get(&LosslessString::from("ses_r_before"))
                    .and_then(|e| e.info.title.as_str()),
                Some("Before Restart")
            );

            let second = index.sync_durable_journal(&client).unwrap();
            assert_eq!(second.applied, 0);
            assert_eq!(second.rebuilt_partitions, 0);

            let dup_key = key(&LosslessString::from("ses_r_before"));
            let dup = index
                .publish_derived_changes(
                    &client,
                    &[(SessionTable::NAME, dup_key.clone())],
                    "put",
                    journal::JournalLimits::default(),
                )
                .unwrap();
            assert_eq!(dup.published, 1);
            let dup_replay = index.sync_durable_journal(&client).unwrap();
            assert_eq!(dup_replay.applied, 1);
            let after_dup = service.index_snapshot().unwrap();
            assert_eq!(after_dup.sessions.by_id.len(), 2);
            assert_eq!(
                after_dup
                    .get(&LosslessString::from("ses_r_before"))
                    .and_then(|e| e.info.title.as_str()),
                Some("Before Restart")
            );

            drop((snap, after_dup, service, index));
            store.shutdown().unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[compio::test]
    async fn derived_journal_truncation_marks_gap_and_forces_rebuild_across_restart() {
        let dir = temp_index_dir("truncation-gap");
        let file = dir.join("core.redb");
        let catalog = native::catalog(DatabaseKind::Core);

        {
            let store =
                Store::initialize(&file, Options::core(), catalog, Metadata::new([52; 16], 1))
                    .unwrap();
            seed_idx_project(&store);
            let client = store.client();
            let service = Service::new(client.clone());
            let index = SessionIndex::for_client(&client);

            service
                .create(create_event("ses_gap_00", None, "Seed 0", 100))
                .await
                .unwrap();
            let baseline = index.sync_durable_journal(&client).unwrap();
            assert_eq!(baseline.rebuilt_partitions, journal::PARTITIONS);
            assert_eq!(baseline.build_epoch, 1);

            for n in 1..=12_i64 {
                let id = format!("ses_gap_{n:02}");
                let title = format!("Gap {n}");
                service
                    .create(create_event(&id, None, &title, 100 + n * 10))
                    .await
                    .unwrap();
            }

            let tight = journal::JournalLimits {
                max_entries: 4,
                max_bytes: journal::DEFAULT_MAX_BYTES,
            };
            let (ingested, publish, _) = journal::ingest_business_facts(&client, tight).unwrap();
            assert!(ingested >= 12);
            assert!(
                publish.truncated > 0,
                "tight cap must truncate older derived entries"
            );
            assert!(
                publish.gap_marked > 0,
                "truncating past checkpoint must persist gap obligation"
            );
            assert!(
                index
                    .durable_lag(&client)
                    .unwrap()
                    .partitions_needing_rebuild
                    > 0
            );

            drop((service, index));
            store.shutdown().unwrap();
        }

        {
            let store = Store::open(&file, Options::core(), catalog).unwrap();
            let client = store.client();
            let service = Service::new(client.clone());
            let index = SessionIndex::for_client(&client);

            let lag = index.durable_lag(&client).unwrap();
            assert!(
                lag.partitions_needing_rebuild > 0,
                "persisted truncation gap must survive restart"
            );

            let recovered = index.sync_durable_journal(&client).unwrap();
            assert!(
                recovered.rebuilt_partitions > 0,
                "gap must force rebuild instead of skipping business facts"
            );
            assert_eq!(recovered.build_epoch, 2);

            let lag_after = index.durable_lag(&client).unwrap();
            assert_eq!(lag_after.partitions_needing_rebuild, 0);
            assert_eq!(lag_after.total_pending, 0);

            let snap = service.index_snapshot().unwrap();
            assert_eq!(snap.sessions.by_id.len(), 13);
            for n in 0..=12_i64 {
                let id = LosslessString::from(format!("ses_gap_{n:02}"));
                assert!(
                    snap.get(&id).is_some(),
                    "missing session {id:?} after rebuild"
                );
            }

            drop((snap, service, index));
            store.shutdown().unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[compio::test]
    async fn durable_journal_backlog_recovers_in_bounded_slices_without_losing_sessions() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(DatabaseKind::Core),
            Metadata::new([54; 16], 1),
        )
        .unwrap();
        seed_idx_project(&store);
        let client = store.client();
        let service = Service::new(client.clone());
        let index = SessionIndex::for_client(&client);
        service
            .create(create_event("ses_slice_000", None, "Slice 0", 100))
            .await
            .unwrap();
        let _ = index.recover_if_needed(&client).unwrap();
        let backlog = journal::DEFAULT_BATCH_LIMIT as i64 * 3;
        for n in 1..=backlog {
            let id = format!("ses_slice_{n:03}");
            service
                .create(create_event(&id, None, "Slice", 100 + n))
                .await
                .unwrap();
        }
        let before = index.durable_lag(&client).unwrap();
        assert!(before.uningested_facts > journal::DEFAULT_BATCH_LIMIT as i64);

        let _ = index.recover_if_needed(&client).unwrap();
        let after_one = index.durable_lag(&client).unwrap();
        assert!(
            after_one.uningested_facts < before.uningested_facts,
            "a recovery pass made no progress: {before:?} -> {after_one:?}"
        );
        assert!(
            after_one.uningested_facts > 0 || after_one.total_pending > 0,
            "one recovery pass drained the whole backlog in a single unbounded step"
        );

        let mut passes = 1;
        loop {
            let lag = index.durable_lag(&client).unwrap();
            if lag.uningested_facts == 0 && lag.total_pending == 0 {
                break;
            }
            assert!(passes < 64, "bounded recovery never converged: {lag:?}");
            let _ = index.recover_if_needed(&client).unwrap();
            passes += 1;
        }
        let snapshot = service.index_snapshot().unwrap();
        assert_eq!(snapshot.sessions.by_id.len() as i64, backlog + 1);
        drop((snapshot, service, index));
        store.shutdown().unwrap();
    }

    #[test]
    fn durable_journal_unsupported_catalog_returns_typed_error() {
        use ycoding_store::{Catalog, TableDeclaration, resources::KvTable};

        const MINIMAL: Catalog = Catalog::new(1, &[TableDeclaration::of::<SessionTable>()]);
        let store =
            Store::disposable(Options::core(), MINIMAL, Metadata::new([53; 16], 1)).unwrap();
        let client = store.client();

        assert!(!journal::supported(&client));
        let pub_err = journal::publish_changes(
            &client,
            vec![journal::ChangeInput {
                table: SessionTable::NAME.into(),
                entity_key: b"ses_x".to_vec(),
                owner_key: b"ses_x".to_vec(),
                domain: journal::PartitionDomain::Session,
                op: "put".into(),
                fact_seq: None,
                views: vec![SESSION_INDEX_CONSUMER.into()],
            }],
            journal::JournalLimits::default(),
        );
        assert!(matches!(
            pub_err,
            Err(Error::UnregisteredTable(name)) if name == KvTable::NAME
        ));
        let lag_err = journal::consumer_lag(&client, SESSION_INDEX_CONSUMER, 1);
        assert!(matches!(
            lag_err,
            Err(Error::UnregisteredTable(name)) if name == KvTable::NAME
        ));
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn review_event_without_task_write_refreshes_indexed_task_deferred_flag() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(DatabaseKind::Core),
            Metadata::new([55; 16], 1),
        )
        .unwrap();
        seed_idx_project(&store);
        let client = store.client();
        let service = Service::new(client.clone());
        service
            .create(create_event("ses_root_rev", None, "Root", 100))
            .await
            .unwrap();
        service
            .create(create_event(
                "ses_child_rev",
                Some("ses_root_rev"),
                "Child",
                101,
            ))
            .await
            .unwrap();
        client
            .submit(|tx| {
                let model =
                    ycoding_store::session::Document::<ycoding_schema::model::Ref>::from_domain(
                        &ycoding_schema::model::Ref {
                            provider_id: ycoding_schema::provider::Id("test".into()),
                            id: "model".into(),
                            profile: None,
                            variant: None,
                        },
                    )?;
                let source = ycoding_store::session::Document::from_domain(
                    &ycoding_schema::tool_invocation::Source::External(
                        ycoding_schema::tool_invocation::ExternalSource {
                            invocation_id: "inv_rev_1".into(),
                        },
                    ),
                )?;
                TaskTable::insert(
                    tx,
                    &ycoding_store::session::Task {
                        session_id: "ses_child_rev".into(),
                        parent_id: "ses_root_rev".into(),
                        parent_assistant_message_id: None,
                        tool_call_id: None,
                        source: Some(source),
                        invocation_id: Some("inv_rev_1".into()),
                        input_id: "msg_1".into(),
                        description: "Worker".into(),
                        agent: "build".into(),
                        model,
                        prompt_digest: "digest".into(),
                        background: 1,
                        delivery: "steer".into(),
                        state: "waiting".into(),
                        progress: None,
                        progress_time: None,
                        question_id: Some("qst_child_1".into()),
                        question: Some("Which branch should I deploy?".into()),
                        question_data: None,
                        question_time: Some(102),
                        attempt_started: 1,
                        owner_pid: None,
                        owner_started: None,
                        revision: 1,
                        time_created: 101,
                        time_updated: 102,
                        usage_anchor: None,
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();
        let before = service.index_snapshot().unwrap();
        assert_eq!(
            before
                .tasks
                .get(&"ses_child_rev".into())
                .unwrap()
                .question
                .as_ref()
                .unwrap()
                .deferred,
            None
        );

        client
            .submit(|tx| {
                crate::session::review_fold::append(
                    tx,
                    &"ses_child_rev".into(),
                    crate::session::review_fold::DEFERRED,
                    103,
                    ycoding_schema::ObjectEncoder::new()
                        .field("sessionID", "ses_child_rev")
                        .field("itemID", "rvw_child_1")
                        .field("kind", "subagent_question")
                        .field("reason", "defer_entry")
                        .field(
                            "origin",
                            &ycoding_schema::session_review::Origin::Question {
                                question_id: ycoding_schema::session_orchestration::QuestionId(
                                    "qst_child_1".into(),
                                ),
                            },
                        )
                        .field(
                            "payload",
                            &ycoding_schema::ObjectEncoder::new()
                                .field("type", "subagent_question")
                                .field("text", "Which branch should I deploy?")
                                .finish(),
                        )
                        .finish(),
                )?;
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();

        let after = service.index_snapshot().unwrap();
        assert_eq!(
            after
                .tasks
                .get(&"ses_child_rev".into())
                .unwrap()
                .question
                .as_ref()
                .unwrap()
                .deferred,
            Some(true)
        );
        drop((before, after, service));
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn index_tracks_archive_to_removed_transition_and_clears_on_unarchive() {
        let store = new_store();
        let service = Service::new(store.client());
        let sid = session::Id::new("ses_idx_rm").unwrap();
        service
            .create(create_event("ses_idx_rm", None, "Removable", 100))
            .await
            .unwrap();

        assert!(
            service
                .change(&sid, crate::session::lifecycle::Change::Archive)
                .await
                .unwrap()
        );
        let archived_snap = service.index_snapshot().unwrap();
        let archived_entry = archived_snap.get(&"ses_idx_rm".into()).unwrap();
        assert!(archived_entry.archived);
        assert!(archived_entry.removed.is_none());
        let archived_rev = archived_snap.active_order_revision;

        assert!(
            service
                .change(&sid, crate::session::lifecycle::Change::RemoveFromWorkspace)
                .await
                .unwrap()
        );
        let removed_snap = service.index_snapshot().unwrap();
        let removed_entry = removed_snap.get(&"ses_idx_rm".into()).unwrap();
        assert!(removed_entry.archived);
        assert!(removed_entry.removed.is_some());
        assert!(removed_snap.active_order_revision > archived_rev);

        assert!(
            service
                .change(&sid, crate::session::lifecycle::Change::Unarchive)
                .await
                .unwrap()
        );
        let restored_snap = service.index_snapshot().unwrap();
        let restored_entry = restored_snap.get(&"ses_idx_rm".into()).unwrap();
        assert!(!restored_entry.archived);
        assert!(restored_entry.removed.is_none());

        drop((archived_snap, removed_snap, restored_snap, service));
        store.shutdown().unwrap();
    }

    fn journal_store(identity: u8) -> Store {
        let store = Store::disposable(
            Options::core(),
            native::catalog(DatabaseKind::Core),
            Metadata::new([identity; 16], 1),
        )
        .unwrap();
        seed_idx_project(&store);
        store
    }

    fn consume_views(client: &Client) {
        while ycoding_store::workspace_view::consume(client)
            .unwrap()
            .position
            .behind()
            > 0
        {}
        while ycoding_store::usage_cells::consume(client)
            .unwrap()
            .position
            .behind()
            > 0
        {}
    }

    fn retire(client: &Client, held: Option<i64>) -> i64 {
        use ycoding_store::analytics::facts;
        consume_views(client);
        while let facts::Retirement::Retired(_) =
            facts::retire_batch(client, 1, held, |_| Ok(u64::MAX)).unwrap()
        {}
        facts::retained_floor(&client.snapshot().unwrap()).unwrap()
    }

    fn recover(index: &SessionIndex, client: &Client) -> Vec<&'static str> {
        let mut reasons = Vec::new();
        loop {
            let recovery = index.recover_if_needed(client).unwrap();
            reasons.extend(recovery.reason);
            if !recovery.more {
                return reasons;
            }
        }
    }

    async fn create_sessions(service: &Service, prefix: &str, count: usize) {
        for first in (0..count).step_by(32) {
            let created = (first..count.min(first + 32)).map(|n| {
                service.create(create_event(&format!("{prefix}_{n}"), None, "Before", 100))
            });
            for result in futures_util::future::join_all(created).await {
                result.unwrap();
            }
        }
    }

    #[compio::test]
    async fn commits_from_several_sessions_beside_retirement_rebuild_nothing() {
        let store = journal_store(71);
        let client = store.client();
        let service = Service::new(client.clone());
        let index = SessionIndex::for_client(&client);
        create_sessions(&service, "ses_first", 3).await;
        assert_eq!(
            retire(&client, index.retirement_hold(&client).unwrap()),
            0,
            "retired facts the journal never read"
        );
        recover(&index, &client);

        for round in 0..8 {
            create_sessions(&service, &format!("ses_round_{round}"), 3).await;
            retire(&client, index.retirement_hold(&client).unwrap());
            assert_eq!(recover(&index, &client), Vec::<&str>::new(), "{round}");
        }
        assert!(retire(&client, index.retirement_hold(&client).unwrap()) > 0);
        assert_eq!(index.snapshot().unwrap().sessions.by_id.len(), 27);
        drop((service, index));
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn a_journal_that_retirement_passed_rebuilds_once() {
        let store = journal_store(72);
        let client = store.client();
        let service = Service::new(client.clone());
        let index = SessionIndex::for_client(&client);
        create_sessions(&service, "ses_first", 3).await;
        recover(&index, &client);
        create_sessions(&service, "ses_passed", 3).await;
        retire(&client, None);

        assert_eq!(recover(&index, &client), vec!["journal_behind_retirement"]);
        create_sessions(&service, "ses_after", 3).await;
        retire(&client, index.retirement_hold(&client).unwrap());
        assert_eq!(recover(&index, &client), Vec::<&str>::new());
        assert_eq!(index.snapshot().unwrap().sessions.by_id.len(), 9);
        drop((service, index));
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn a_checkpoint_of_another_database_generation_rebuilds_once() {
        let store = journal_store(73);
        let client = store.client();
        let service = Service::new(client.clone());
        let index = SessionIndex::for_client(&client);
        create_sessions(&service, "ses_first", 3).await;
        recover(&index, &client);
        journal::write_checkpoint_for_test(
            &client,
            &journal::PartitionCheckpoint {
                consumer: SESSION_INDEX_CONSUMER.to_owned(),
                schema_version: SESSION_INDEX_SCHEMA_VERSION,
                partition: 0,
                database_id: String::new(),
                database_generation: 9,
                build_epoch: 1,
                applied_offset: 0,
                gap_from: None,
                rebuild_required: false,
                last_fact_seq: 0,
            },
        )
        .unwrap();
        create_sessions(&service, "ses_next", 1).await;

        assert_eq!(recover(&index, &client), vec!["database_changed"]);
        create_sessions(&service, "ses_after", 1).await;
        assert_eq!(recover(&index, &client), Vec::<&str>::new());
        drop((service, index));
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn a_commit_settles_while_a_rebuild_is_held_and_the_index_shows_it_afterwards() {
        let store = journal_store(74);
        let client = store.client();
        let service = Service::new(client.clone());
        let index = SessionIndex::for_client(&client);
        recover(&index, &client);
        create_sessions(&service, "ses_held", 300).await;
        retire(&client, None);

        let settled = std::rc::Rc::new(std::cell::Cell::new(false));
        let progress: std::rc::Rc<dyn Fn()> = {
            let settled = settled.clone();
            let index = index.clone();
            let client = client.clone();
            std::rc::Rc::new(move || {
                if settled.get() || index.state.try_lock().is_ok() {
                    return;
                }
                let writer = client.clone();
                let (send, receive) = std::sync::mpsc::channel();
                thread::spawn(move || {
                    let result = writer
                        .submit(|tx| {
                            let mut row =
                                tx.get::<SessionTable>(&key(&"ses_held_0".into()))?.unwrap();
                            row.title = "Retitled".into();
                            SessionTable::put(tx, &row)
                        })
                        .unwrap()
                        .wait();
                    let _ = send.send(result.is_ok());
                });
                assert_eq!(
                    receive.recv_timeout(std::time::Duration::from_secs(10)),
                    Ok(true),
                    "a commit waited for the rebuild"
                );
                retire(&client, index.retirement_hold(&client).unwrap());
                settled.set(true);
            })
        };
        let report =
            journal::observe_writes(progress, || index.sync_durable_journal(&client)).unwrap();

        assert_eq!(report.rebuilt_partitions, journal::PARTITIONS);
        assert!(
            settled.get(),
            "the rebuild reported no progress while it read"
        );
        retire(&client, index.retirement_hold(&client).unwrap());
        let next = index.sync_durable_journal(&client).unwrap();
        assert_eq!(next.rebuilt_partitions, 0);
        assert_eq!(
            index
                .snapshot()
                .unwrap()
                .get(&"ses_held_0".into())
                .unwrap()
                .title_text,
            "Retitled"
        );
        drop((service, index));
        store.shutdown().unwrap();
    }
}
