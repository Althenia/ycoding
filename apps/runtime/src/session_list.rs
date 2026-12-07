use crate::{
    convert, cursor,
    dispatch::{Failure, Invocation},
    remote_derived::target,
};
use std::{cmp::Ordering, collections::BTreeSet, iter::Peekable, ops::Bound, sync::Arc};
use ycoding_core::session::{
    index::{
        self, ActiveTimeKey, PinnedKey, ScopeOrders, SessionEntry, SessionIndexSnapshot, UpdatedKey,
    },
    list::{Background, Order, Parent, Query, Scope},
    outstanding,
    prompt_cache::sha256,
};
use ycoding_core::ycoding_schema::{
    JsonObject, JsonValue, LosslessString, parse_json,
    project_id::ProjectId,
    schema::{AbsolutePath, Finite},
    session, stringify_json,
    workspace_id::WorkspaceId,
};
use ycoding_core::ycoding_store::Error;
use ycoding_protocol::{limits, v5};

const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 200;
const MAX_CURSOR_BYTES: usize = 1024;
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Ascending,
    Descending,
    Pinned,
    Active,
}

struct Key {
    id: String,
    updated: i64,
    active: i64,
    pinned: Option<i64>,
    running: bool,
    waiting: bool,
}

struct Anchor {
    key: Key,
    previous: bool,
    epoch: Option<String>,
}

#[derive(Default)]
struct Classification {
    running_ids: BTreeSet<LosslessString>,
    live_running_roots: BTreeSet<LosslessString>,
    live_running_roots_by_active: BTreeSet<ActiveTimeKey>,
    live_waiting_roots: BTreeSet<LosslessString>,
    live_waiting_roots_by_active: BTreeSet<ActiveTimeKey>,
    lost_roots: BTreeSet<LosslessString>,
}

impl Classification {
    fn is_running_root(&self, id: &LosslessString, index: &SessionIndexSnapshot) -> bool {
        index.status.durable_running_roots.contains(id) || self.live_running_roots.contains(id)
    }

    fn is_waiting_root(&self, id: &LosslessString, index: &SessionIndexSnapshot) -> bool {
        index.reviews.roots_with_open_reviews.contains(id) || self.live_waiting_roots.contains(id)
    }

    fn is_running(&self, entry: &SessionEntry, index: &SessionIndexSnapshot) -> bool {
        let id = entry.info.id.as_lossless();
        if entry.info.parent_id.is_none() {
            self.is_running_root(id, index)
        } else {
            self.running_ids.contains(id)
        }
    }

    fn is_waiting(&self, entry: &SessionEntry, index: &SessionIndexSnapshot) -> bool {
        entry.info.parent_id.is_none() && self.is_waiting_root(entry.info.id.as_lossless(), index)
    }

    fn key(&self, entry: &SessionEntry, index: &SessionIndexSnapshot) -> Key {
        let waiting = self.is_waiting(entry, index);
        let running = entry.info.parent_id.is_none() && self.is_running(entry, index) && !waiting;
        Key {
            id: entry.id_text.clone(),
            updated: entry.updated,
            active: entry.active,
            pinned: entry.pinned,
            running,
            waiting,
        }
    }
}

struct Page {
    items: Vec<Arc<SessionEntry>>,
    previous: Option<Key>,
    next: Option<Key>,
}

impl Page {
    fn empty() -> Self {
        Self {
            items: Vec::new(),
            previous: None,
            next: None,
        }
    }
}

enum WorkspaceFilter {
    Any,
    Missing,
    Exact {
        project: LosslessString,
        directory: LosslessString,
        workspace: Option<LosslessString>,
    },
}

#[derive(PartialEq, Eq)]
enum ParentFilter {
    Any,
    Root,
    Child {
        raw: LosslessString,
        readable: String,
    },
}

struct Filter {
    workspace: WorkspaceFilter,
    directory: Option<LosslessString>,
    project: Option<LosslessString>,
    parent: ParentFilter,
    background: Background,
    status: Option<i32>,
    needle: Option<String>,
    summary: bool,
}

impl Filter {
    fn matches_base(&self, entry: &SessionEntry) -> bool {
        if self.background != Background::Include && entry.is_dots_unattributed {
            return false;
        }
        match &self.workspace {
            WorkspaceFilter::Any => {}
            WorkspaceFilter::Missing => return false,
            WorkspaceFilter::Exact {
                project,
                directory,
                workspace,
            } => {
                if entry.info.project_id.as_lossless() != project
                    || entry.normalized_directory.as_ref() != Some(directory)
                    || entry
                        .info
                        .location
                        .workspace_id
                        .as_ref()
                        .map(|id| id.as_lossless())
                        != workspace.as_ref()
                {
                    return false;
                }
            }
        }
        if let Some(directory) = &self.directory
            && entry.info.location.directory.as_lossless() != directory
        {
            return false;
        }
        if let Some(project) = &self.project
            && entry.info.project_id.as_lossless() != project
        {
            return false;
        }
        match &self.parent {
            ParentFilter::Any => {}
            ParentFilter::Root => {
                if entry.info.parent_id.is_some() {
                    return false;
                }
            }
            ParentFilter::Child { readable, .. } => {
                if entry
                    .info
                    .parent_id
                    .as_ref()
                    .map(|id| convert::readable(id.as_lossless()))
                    .as_deref()
                    != Some(readable.as_str())
                {
                    return false;
                }
            }
        }
        if let Some(needle) = &self.needle
            && !entry.matches_search(needle, self.summary)
        {
            return false;
        }
        true
    }

    fn matches(
        &self,
        entry: &SessionEntry,
        index: &SessionIndexSnapshot,
        classification: &Classification,
    ) -> bool {
        if !self.matches_base(entry) {
            return false;
        }
        match self.status {
            None => true,
            Some(1) => {
                classification.is_running(entry, index) && !classification.is_waiting(entry, index)
            }
            Some(2) => {
                !classification.is_running(entry, index)
                    && !classification.is_waiting(entry, index)
                    && !entry.archived
            }
            Some(3) => classification.is_waiting(entry, index),
            Some(_) => false,
        }
    }
}

pub async fn list(
    invocation: Invocation,
    request: v5::SessionListRequest,
) -> Result<v5::SessionListResult, Failure> {
    if !invocation.remote {
        return local(&invocation, request);
    }
    let core = invocation.core()?;
    let query = &request.query;
    let limit = match query.limit {
        None => DEFAULT_LIMIT,
        Some(limit) if (1..=MAX_LIMIT as u64).contains(&limit) => limit as usize,
        Some(_) => return Err(Failure::Invalid("invalid limit".into())),
    };
    let sort = match query.order.map(v5::SessionsQueryOrder::try_from) {
        Some(Ok(v5::SessionsQueryOrder::SessionsqueryOrderAsc)) => Sort::Ascending,
        Some(Ok(v5::SessionsQueryOrder::SessionsqueryOrderDesc)) | None => Sort::Descending,
        Some(Ok(v5::SessionsQueryOrder::SessionsqueryOrderPinned)) => Sort::Pinned,
        Some(Ok(v5::SessionsQueryOrder::SessionsqueryOrderActive)) => Sort::Active,
        Some(_) => return Err(Failure::Invalid("invalid order".into())),
    };
    let summary = match query.search_fields {
        None | Some(0) => false,
        Some(1) => true,
        Some(_) => return Err(Failure::Invalid("invalid searchFields".into())),
    };
    let status = match query.status {
        None | Some(0) => None,
        Some(value @ 1..=3) => Some(value),
        Some(_) => return Err(Failure::Invalid("invalid status".into())),
    };
    let anchor = match &query.cursor {
        Some(cursor) => Some(decode_anchor(
            &convert::domain(cursor)?.to_utf8().map_err(invalid_cursor)?,
            sort,
        )?),
        None => None,
    };
    if (query.around.is_some() || query.before.is_some())
        && (sort != Sort::Active || anchor.is_some() || query.around.is_none())
    {
        return Err(Failure::Invalid("invalid Session window".into()));
    }
    if query.before.is_some_and(|before| before >= limit as u64) {
        return Err(Failure::Invalid("invalid before".into()));
    }
    let around = query
        .around
        .as_ref()
        .map(convert::identifier::<session::Id>)
        .transpose()?;
    let workspace = match &query.workspace {
        None => WorkspaceFilter::Any,
        Some(token) => {
            let token = convert::domain(token)?;
            match target::workspace_lookup_async(core, &token, true).await? {
                Some(candidate) => WorkspaceFilter::Exact {
                    project: candidate.project,
                    directory: candidate.directory,
                    workspace: candidate.workspace,
                },
                None => WorkspaceFilter::Missing,
            }
        }
    };
    let directory = query.directory.as_ref().map(convert::domain).transpose()?;
    let project = query.project.as_ref().map(convert::domain).transpose()?;
    let needle = query
        .search
        .as_ref()
        .map(convert::domain)
        .transpose()?
        .map(|search| convert::readable(&search).to_lowercase());
    let parent = match query
        .parent_id
        .as_ref()
        .and_then(|parent| parent.kind.as_ref())
    {
        Some(v5::sessions_query_parent_id::Kind::Value1(id)) => {
            let raw = convert::domain(id)?;
            let readable = convert::readable(&raw);
            ParentFilter::Child { raw, readable }
        }
        Some(v5::sessions_query_parent_id::Kind::Clear(_)) => ParentFilter::Root,
        None => ParentFilter::Any,
    };
    let filter = Filter {
        workspace,
        directory,
        project,
        parent,
        background: background(query)?,
        status,
        needle,
        summary,
    };
    let index = core.sessions.index_snapshot().map_err(index_failure)?;
    let classified = sort == Sort::Active || status.is_some();
    let classification = if classified {
        classify(core, &index)
    } else {
        Classification::default()
    };
    let epoch =
        (sort == Sort::Active).then(|| active_epoch(query, &index, &filter, &classification));
    if anchor
        .as_ref()
        .is_some_and(|anchor| sort == Sort::Active && anchor.epoch != epoch)
    {
        return Ok(v5::SessionListResult {
            data: v5::SessionsResponse {
                data: v5::SessionsResponseData { items: Vec::new() },
                cursor: v5::SessionsResponseCursor {
                    previous: None,
                    next: None,
                },
                status: None,
                stale: Some(true),
            },
        });
    }
    let Page {
        items: page,
        previous,
        next,
    } = match sort {
        Sort::Ascending | Sort::Descending => paginate_updated(
            &index,
            &filter,
            &classification,
            sort,
            anchor.as_ref(),
            limit,
        ),
        Sort::Pinned => paginate_pinned(&index, &filter, &classification, anchor.as_ref(), limit),
        Sort::Active => {
            if let Some(scope) = select_scope_orders(&index, &filter) {
                if let Some(around) = around {
                    paginate_active_around(
                        &index,
                        scope,
                        &filter,
                        &classification,
                        &around,
                        query.before.unwrap_or_default() as usize,
                        limit,
                    )
                } else {
                    paginate_active(
                        &index,
                        scope,
                        &filter,
                        &classification,
                        anchor.as_ref(),
                        limit,
                    )
                }
            } else {
                Page::empty()
            }
        }
    };
    let page_status = classified.then(|| {
        let loss_only = page
            .iter()
            .filter(|entry| {
                entry.info.parent_id.is_none()
                    && classification
                        .lost_roots
                        .contains(entry.info.id.as_lossless())
                    && !classification.is_waiting(entry, &index)
            })
            .map(|entry| entry.id_text.clone())
            .collect::<Vec<_>>();
        v5::Status {
            running: page
                .iter()
                .filter(|entry| classification.is_running(entry, &index))
                .map(|entry| entry.id_text.clone())
                .collect(),
            attention: page
                .iter()
                .filter(|entry| {
                    classification.is_waiting(entry, &index) || loss_only.contains(&entry.id_text)
                })
                .map(|entry| entry.id_text.clone())
                .collect(),
            lost: (!loss_only.is_empty()).then_some(v5::IdentifierList { items: loss_only }),
            outstanding: None,
            failed: None,
            details: None,
        }
    });
    Ok(v5::SessionListResult {
        data: v5::SessionsResponse {
            cursor: v5::SessionsResponseCursor {
                previous: previous
                    .map(|key| encode_anchor(&key, "previous", sort, epoch.as_deref()))
                    .transpose()?
                    .map(|value| convert::text(&value)),
                next: next
                    .map(|key| encode_anchor(&key, "next", sort, epoch.as_deref()))
                    .transpose()?
                    .map(|value| convert::text(&value)),
            },
            data: v5::SessionsResponseData {
                items: page
                    .iter()
                    .map(|entry| convert::session_info(&entry.info))
                    .collect::<Result<_, _>>()
                    .map_err(|_| unrepresentable())?,
            },
            status: page_status,
            stale: None,
        },
    })
}

struct MergeSorted<A: Iterator, B: Iterator> {
    a: Peekable<A>,
    b: Peekable<B>,
    reverse: bool,
}

impl<A: Iterator, B: Iterator> MergeSorted<A, B> {
    fn new(a: A, b: B, reverse: bool) -> Self {
        Self {
            a: a.peekable(),
            b: b.peekable(),
            reverse,
        }
    }
}

impl<'a, T: Ord + 'a, A, B> Iterator for MergeSorted<A, B>
where
    A: Iterator<Item = &'a T>,
    B: Iterator<Item = &'a T>,
{
    type Item = &'a T;

    fn next(&mut self) -> Option<Self::Item> {
        match (self.a.peek(), self.b.peek()) {
            (Some(left), Some(right)) => {
                let ord = if self.reverse {
                    right.cmp(left)
                } else {
                    left.cmp(right)
                };
                match ord {
                    Ordering::Less => self.a.next(),
                    Ordering::Greater => self.b.next(),
                    Ordering::Equal => {
                        let _ = self.b.next();
                        self.a.next()
                    }
                }
            }
            (Some(_), None) => self.a.next(),
            (None, Some(_)) => self.b.next(),
            (None, None) => None,
        }
    }
}

fn select_scope_orders<'a>(
    index: &'a SessionIndexSnapshot,
    filter: &Filter,
) -> Option<&'a ScopeOrders> {
    let mut best = &index.orders.global;
    match &filter.workspace {
        WorkspaceFilter::Any => {}
        WorkspaceFilter::Missing => return None,
        WorkspaceFilter::Exact {
            project,
            directory,
            workspace,
        } => {
            let by_project = index.scope_orders_for_project(project)?;
            if by_project.len() < best.len() {
                best = by_project;
            }
            let by_dir = index.scope_orders_for_normalized_directory(directory)?;
            if by_dir.len() < best.len() {
                best = by_dir;
            }
            if let Some(workspace) = workspace {
                let by_ws = index.scope_orders_for_workspace(workspace)?;
                if by_ws.len() < best.len() {
                    best = by_ws;
                }
            }
        }
    }
    if let Some(directory) = &filter.directory {
        let orders = index.scope_orders_for_directory(directory)?;
        if orders.len() < best.len() {
            best = orders;
        }
    }
    if let Some(project) = &filter.project {
        let orders = index.scope_orders_for_project(project)?;
        if orders.len() < best.len() {
            best = orders;
        }
    }
    match &filter.parent {
        ParentFilter::Any => {}
        ParentFilter::Root => {
            let orders = index.scope_orders_for_parent(None)?;
            if orders.len() < best.len() {
                best = orders;
            }
        }
        ParentFilter::Child { raw, .. } => {
            if raw.as_str().is_some() {
                let orders = index.scope_orders_for_parent(Some(raw))?;
                if orders.len() < best.len() {
                    best = orders;
                }
            }
        }
    }
    Some(best)
}

fn classify(core: &crate::Core, index: &SessionIndexSnapshot) -> Classification {
    let active = core.execution.active();
    let jobs = core.execution.jobs();
    let work = outstanding::read_from_snapshot(index, jobs, &active, false);
    let mut live_running_roots = BTreeSet::new();
    let mut live_running_roots_by_active = BTreeSet::new();
    for id in &work.running {
        if let Some(root) = index.root_id_of(id)
            && !index.status.durable_running_roots.contains(root)
            && live_running_roots.insert(root.clone())
            && let Some(entry) = index.get(root)
        {
            live_running_roots_by_active.insert(entry.active_time_key());
        }
    }
    let lost_roots = work
        .lost
        .iter()
        .filter_map(|id| index.root_id_of(id).cloned())
        .collect::<BTreeSet<_>>();
    let mut live_waiting_roots = BTreeSet::new();
    let mut live_waiting_roots_by_active = BTreeSet::new();
    let mut add_waiting = |session_id: &LosslessString| {
        if let Some(root) = index.root_id_of(session_id)
            && !index.reviews.roots_with_open_reviews.contains(root)
            && live_waiting_roots.insert(root.clone())
            && let Some(entry) = index.get(root)
        {
            live_waiting_roots_by_active.insert(entry.active_time_key());
        }
    };
    for group in core.locations.loaded_groups() {
        for services in group {
            for request in services.permissions.list() {
                add_waiting(request.session_id.as_lossless());
            }
            for request in services.questions.list() {
                add_waiting(request.session_id.as_lossless());
            }
            for (_, request) in services.guardrails.list_ordered() {
                add_waiting(request.session_id.as_lossless());
            }
        }
    }
    for forms in core.locations.all_form_sets() {
        for form in forms.list(None) {
            add_waiting(&form.session_id);
        }
    }
    Classification {
        running_ids: work.running,
        live_running_roots,
        live_running_roots_by_active,
        live_waiting_roots,
        live_waiting_roots_by_active,
        lost_roots,
    }
}

fn active_epoch(
    query: &v5::SessionsQuery,
    index: &SessionIndexSnapshot,
    filter: &Filter,
    classification: &Classification,
) -> String {
    let mut filters = query.clone();
    filters.cursor = None;
    filters.around = None;
    filters.before = None;
    filters.limit = None;
    let scope_revision = match (&filter.workspace, &filter.directory, &filter.project) {
        (WorkspaceFilter::Missing, _, _) => 0,
        (WorkspaceFilter::Exact { directory, .. }, _, _) => {
            index.normalized_directory_active_revision(directory)
        }
        (_, Some(directory), _) => index.directory_active_revision(directory),
        (_, None, Some(project)) => index.project_active_revision(project),
        (WorkspaceFilter::Any, None, None) => index.active_order_revision,
    };
    let mut material = format!(
        "v3\0{}\0{}\0{}\0",
        index.boot_epoch,
        base64url(&prost::Message::encode_to_vec(&filters)),
        scope_revision
    );
    for id in MergeSorted::new(
        index.reviews.roots_with_open_reviews.iter(),
        classification.live_waiting_roots.iter(),
        false,
    ) {
        if let Some(entry) = index.get(id)
            && filter.matches_base(entry)
        {
            material.push_str("w:");
            material.push_str(&entry.id_text);
            material.push('\0');
        }
    }
    for id in MergeSorted::new(
        index.status.durable_running_roots.iter(),
        classification.live_running_roots.iter(),
        false,
    ) {
        if !classification.is_waiting_root(id, index)
            && let Some(entry) = index.get(id)
            && filter.matches_base(entry)
        {
            material.push_str("r:");
            material.push_str(&entry.id_text);
            material.push('\0');
        }
    }
    for id in &classification.running_ids {
        if let Some(entry) = index.get(id)
            && entry.info.parent_id.is_some()
            && filter.matches_base(entry)
        {
            material.push_str("c:");
            material.push_str(&entry.id_text);
            material.push('\0');
        }
    }
    sha256(&material)
}

fn paginate_updated(
    index: &SessionIndexSnapshot,
    filter: &Filter,
    classification: &Classification,
    sort: Sort,
    anchor: Option<&Anchor>,
    limit: usize,
) -> Page {
    let Some(scope) = select_scope_orders(index, filter) else {
        return Page::empty();
    };
    let backward = anchor.is_some_and(|anchor| anchor.previous);
    let ascending = (sort == Sort::Ascending) != backward;
    let mut collected = Vec::with_capacity((limit + 1).min(256));
    if ascending {
        let lower = match anchor {
            None => Bound::Unbounded,
            Some(anchor) => {
                Bound::Included(UpdatedKey::lower_bound(anchor.key.updated, &anchor.key.id))
            }
        };
        for key in scope.by_updated.range((lower, Bound::Unbounded)) {
            if let Some(anchor) = anchor
                && (key.updated, key.id_text()) <= (anchor.key.updated, anchor.key.id.as_str())
            {
                continue;
            }
            let Some(entry) = index.get(key.id()) else {
                continue;
            };
            if filter.matches(entry, index, classification) {
                collected.push(Arc::clone(entry));
                if collected.len() > limit {
                    break;
                }
            }
        }
    } else {
        let upper = match anchor {
            None => Bound::Unbounded,
            Some(anchor) => {
                Bound::Excluded(UpdatedKey::lower_bound(anchor.key.updated, &anchor.key.id))
            }
        };
        for key in scope.by_updated.range((Bound::Unbounded, upper)).rev() {
            let Some(entry) = index.get(key.id()) else {
                continue;
            };
            if filter.matches(entry, index, classification) {
                collected.push(Arc::clone(entry));
                if collected.len() > limit {
                    break;
                }
            }
        }
    }
    finalize_page(collected, anchor, limit, |entry| {
        classification.key(entry, index)
    })
}

fn cmp_pinned_position(left: &PinnedKey, right: &PinnedKey) -> Ordering {
    left.bucket
        .cmp(&right.bucket)
        .then_with(|| left.pinned.cmp(&right.pinned))
        .then_with(|| right.updated.cmp(&left.updated))
        .then_with(|| right.id_text().cmp(left.id_text()))
}

fn paginate_pinned(
    index: &SessionIndexSnapshot,
    filter: &Filter,
    classification: &Classification,
    anchor: Option<&Anchor>,
    limit: usize,
) -> Page {
    let Some(scope) = select_scope_orders(index, filter) else {
        return Page::empty();
    };
    let backward = anchor.is_some_and(|anchor| anchor.previous);
    let mut collected = Vec::with_capacity((limit + 1).min(256));
    let anchor_key = anchor
        .map(|anchor| PinnedKey::bound(anchor.key.pinned, anchor.key.updated, &anchor.key.id));
    if !backward {
        let lower = match &anchor_key {
            None => Bound::Unbounded,
            Some(key) => Bound::Included(key.clone()),
        };
        for key in scope.by_pinned.range((lower, Bound::Unbounded)) {
            if let Some(anchor_key) = &anchor_key
                && cmp_pinned_position(key, anchor_key) != Ordering::Greater
            {
                continue;
            }
            let Some(entry) = index.get(key.id()) else {
                continue;
            };
            if filter.matches(entry, index, classification) {
                collected.push(Arc::clone(entry));
                if collected.len() > limit {
                    break;
                }
            }
        }
    } else {
        let upper = match &anchor_key {
            None => Bound::Unbounded,
            Some(key) => Bound::Excluded(key.clone()),
        };
        for key in scope.by_pinned.range((Bound::Unbounded, upper)).rev() {
            let Some(entry) = index.get(key.id()) else {
                continue;
            };
            if filter.matches(entry, index, classification) {
                collected.push(Arc::clone(entry));
                if collected.len() > limit {
                    break;
                }
            }
        }
    }
    finalize_page(collected, anchor, limit, |entry| {
        classification.key(entry, index)
    })
}

fn paginate_active(
    index: &SessionIndexSnapshot,
    scope: &ScopeOrders,
    filter: &Filter,
    classification: &Classification,
    anchor: Option<&Anchor>,
    limit: usize,
) -> Page {
    let collected = match anchor {
        None => collect_active_forward(index, scope, filter, classification, None, limit + 1),
        Some(anchor) if anchor.previous => {
            collect_active_backward(index, scope, filter, classification, &anchor.key, limit + 1)
        }
        Some(anchor) => collect_active_forward(
            index,
            scope,
            filter,
            classification,
            Some(&anchor.key),
            limit + 1,
        ),
    };
    finalize_page(collected, anchor, limit, |entry| {
        classification.key(entry, index)
    })
}

fn paginate_active_around(
    index: &SessionIndexSnapshot,
    scope: &ScopeOrders,
    filter: &Filter,
    classification: &Classification,
    around: &session::Id,
    before: usize,
    limit: usize,
) -> Page {
    let Some(target) = index
        .get(around.as_lossless())
        .filter(|entry| filter.matches(entry, index, classification))
    else {
        return paginate_active(index, scope, filter, classification, None, limit);
    };
    let target_key = classification.key(target, index);
    let mut prefix = collect_active_backward(
        index,
        scope,
        filter,
        classification,
        &target_key,
        before + 1,
    );
    let has_previous = prefix.len() > before;
    prefix.truncate(before);
    prefix.reverse();
    let after_limit = limit.saturating_sub(prefix.len() + 1);
    let mut suffix = collect_active_forward(
        index,
        scope,
        filter,
        classification,
        Some(&target_key),
        after_limit + 1,
    );
    let has_next = suffix.len() > after_limit;
    suffix.truncate(after_limit);
    let mut items = Vec::with_capacity(prefix.len() + 1 + suffix.len());
    items.extend(prefix);
    items.push(Arc::clone(target));
    items.extend(suffix);
    let previous = has_previous
        .then(|| items.first().map(|entry| classification.key(entry, index)))
        .flatten();
    let next = has_next
        .then(|| items.last().map(|entry| classification.key(entry, index)))
        .flatten();
    Page {
        items,
        previous,
        next,
    }
}

fn forward_active_bounds(after: Option<&Key>) -> (Bound<ActiveTimeKey>, Bound<ActiveTimeKey>) {
    match after {
        None => (Bound::Unbounded, Bound::Unbounded),
        Some(key) => (
            Bound::Included(ActiveTimeKey::bound(key.active, &key.id)),
            Bound::Unbounded,
        ),
    }
}

fn backward_active_bounds(before: Option<&Key>) -> (Bound<ActiveTimeKey>, Bound<ActiveTimeKey>) {
    match before {
        None => (Bound::Unbounded, Bound::Unbounded),
        Some(key) => (
            Bound::Unbounded,
            Bound::Excluded(ActiveTimeKey::bound(key.active, &key.id)),
        ),
    }
}

fn collect_active_forward(
    index: &SessionIndexSnapshot,
    scope: &ScopeOrders,
    filter: &Filter,
    classification: &Classification,
    after: Option<&Key>,
    take: usize,
) -> Vec<Arc<SessionEntry>> {
    let mut out = Vec::with_capacity(take.min(256));
    if take == 0 {
        return out;
    }
    let start_bucket = after.map_or(0u8, active_bucket_of_key);
    let child_only = matches!(filter.parent, ParentFilter::Child { .. });

    if start_bucket == 0 && !child_only && (filter.status.is_none() || filter.status == Some(3)) {
        let waiting_total = index.reviews.roots_with_open_reviews_by_active.len()
            + classification.live_waiting_roots_by_active.len();
        if waiting_total > 0 {
            let bounds = forward_active_bounds(after);
            if scope.len() < waiting_total {
                for key in scope.by_active_time.range(bounds) {
                    if let Some(cursor) = after
                        && compare_active_key_to_cursor(key, cursor) != Ordering::Greater
                    {
                        continue;
                    }
                    let Some(entry) = index.get(key.id()) else {
                        continue;
                    };
                    if entry.info.parent_id.is_none()
                        && classification.is_waiting(entry, index)
                        && filter.matches(entry, index, classification)
                    {
                        out.push(Arc::clone(entry));
                        if out.len() >= take {
                            return out;
                        }
                    }
                }
            } else {
                let iter = MergeSorted::new(
                    index
                        .reviews
                        .roots_with_open_reviews_by_active
                        .range(bounds.clone()),
                    classification.live_waiting_roots_by_active.range(bounds),
                    false,
                );
                for key in iter {
                    if let Some(cursor) = after
                        && compare_active_key_to_cursor(key, cursor) != Ordering::Greater
                    {
                        continue;
                    }
                    let Some(entry) = index.get(key.id()) else {
                        continue;
                    };
                    if entry.info.parent_id.is_none()
                        && filter.matches(entry, index, classification)
                    {
                        out.push(Arc::clone(entry));
                        if out.len() >= take {
                            return out;
                        }
                    }
                }
            }
        }
    }

    if start_bucket <= 1 && !child_only && (filter.status.is_none() || filter.status == Some(1)) {
        let running_total = index.status.durable_running_roots_by_active.len()
            + classification.live_running_roots_by_active.len();
        if running_total > 0 {
            let bucket_after = (start_bucket == 1).then_some(after).flatten();
            let bounds = forward_active_bounds(bucket_after);
            if scope.len() < running_total {
                for key in scope.by_active_time.range(bounds) {
                    if let Some(cursor) = bucket_after
                        && compare_active_key_to_cursor(key, cursor) != Ordering::Greater
                    {
                        continue;
                    }
                    let Some(entry) = index.get(key.id()) else {
                        continue;
                    };
                    if entry.info.parent_id.is_none()
                        && classification.is_running(entry, index)
                        && !classification.is_waiting(entry, index)
                        && filter.matches(entry, index, classification)
                    {
                        out.push(Arc::clone(entry));
                        if out.len() >= take {
                            return out;
                        }
                    }
                }
            } else {
                let iter = MergeSorted::new(
                    index
                        .status
                        .durable_running_roots_by_active
                        .range(bounds.clone()),
                    classification.live_running_roots_by_active.range(bounds),
                    false,
                );
                for key in iter {
                    if let Some(cursor) = bucket_after
                        && compare_active_key_to_cursor(key, cursor) != Ordering::Greater
                    {
                        continue;
                    }
                    let Some(entry) = index.get(key.id()) else {
                        continue;
                    };
                    if entry.info.parent_id.is_none()
                        && !classification.is_waiting(entry, index)
                        && filter.matches(entry, index, classification)
                    {
                        out.push(Arc::clone(entry));
                        if out.len() >= take {
                            return out;
                        }
                    }
                }
            }
        }
    }

    let include_idle_bucket = filter.status != Some(3)
        && !(filter.status == Some(1) && filter.parent == ParentFilter::Root);
    if include_idle_bucket {
        let bucket_after = (start_bucket == 2).then_some(after).flatten();
        if filter.status == Some(1) && scope.len() > classification.running_ids.len() {
            let mut running_children = classification
                .running_ids
                .iter()
                .filter_map(|id| index.get(id))
                .filter(|entry| {
                    entry.info.parent_id.is_some()
                        && filter.matches(entry, index, classification)
                        && bucket_after.is_none_or(|cursor| {
                            compare_active_within_bucket(entry, cursor) == Ordering::Greater
                        })
                })
                .cloned()
                .collect::<Vec<_>>();
            running_children.sort_by(|left, right| {
                right
                    .active
                    .cmp(&left.active)
                    .then_with(|| left.id_text.cmp(&right.id_text))
            });
            let remaining = take.saturating_sub(out.len());
            out.extend(running_children.into_iter().take(remaining));
            return out;
        }
        let bounds = forward_active_bounds(bucket_after);
        for key in scope.by_active_time.range(bounds) {
            if let Some(cursor) = bucket_after
                && compare_active_key_to_cursor(key, cursor) != Ordering::Greater
            {
                continue;
            }
            let Some(entry) = index.get(key.id()) else {
                continue;
            };
            if entry.info.parent_id.is_none()
                && (classification.is_waiting(entry, index)
                    || classification.is_running(entry, index))
            {
                continue;
            }
            if filter.matches(entry, index, classification) {
                out.push(Arc::clone(entry));
                if out.len() >= take {
                    return out;
                }
            }
        }
    }
    out
}

fn collect_active_backward(
    index: &SessionIndexSnapshot,
    scope: &ScopeOrders,
    filter: &Filter,
    classification: &Classification,
    before: &Key,
    take: usize,
) -> Vec<Arc<SessionEntry>> {
    let mut out = Vec::with_capacity(take.min(256));
    if take == 0 {
        return out;
    }
    let start_bucket = active_bucket_of_key(before);
    let child_only = matches!(filter.parent, ParentFilter::Child { .. });
    let include_idle_bucket = filter.status != Some(3)
        && !(filter.status == Some(1) && filter.parent == ParentFilter::Root);

    if start_bucket == 2 && include_idle_bucket {
        if filter.status == Some(1) && scope.len() > classification.running_ids.len() {
            let mut running_children = classification
                .running_ids
                .iter()
                .filter_map(|id| index.get(id))
                .filter(|entry| {
                    entry.info.parent_id.is_some()
                        && filter.matches(entry, index, classification)
                        && compare_active_within_bucket(entry, before) == Ordering::Less
                })
                .cloned()
                .collect::<Vec<_>>();
            running_children.sort_by(|left, right| {
                left.active
                    .cmp(&right.active)
                    .then_with(|| right.id_text.cmp(&left.id_text))
            });
            out.extend(running_children.into_iter().take(take));
            if out.len() >= take {
                return out;
            }
        } else {
            let bounds = backward_active_bounds(Some(before));
            for key in scope.by_active_time.range(bounds).rev() {
                let Some(entry) = index.get(key.id()) else {
                    continue;
                };
                if entry.info.parent_id.is_none()
                    && (classification.is_waiting(entry, index)
                        || classification.is_running(entry, index))
                {
                    continue;
                }
                if filter.matches(entry, index, classification) {
                    out.push(Arc::clone(entry));
                    if out.len() >= take {
                        return out;
                    }
                }
            }
        }
    }

    if start_bucket >= 1 && !child_only && (filter.status.is_none() || filter.status == Some(1)) {
        let running_total = index.status.durable_running_roots_by_active.len()
            + classification.live_running_roots_by_active.len();
        if running_total > 0 {
            let bucket_before = (start_bucket == 1).then_some(before);
            let bounds = backward_active_bounds(bucket_before);
            if scope.len() < running_total {
                for key in scope.by_active_time.range(bounds).rev() {
                    let Some(entry) = index.get(key.id()) else {
                        continue;
                    };
                    if entry.info.parent_id.is_none()
                        && classification.is_running(entry, index)
                        && !classification.is_waiting(entry, index)
                        && filter.matches(entry, index, classification)
                    {
                        out.push(Arc::clone(entry));
                        if out.len() >= take {
                            return out;
                        }
                    }
                }
            } else {
                let iter = MergeSorted::new(
                    index
                        .status
                        .durable_running_roots_by_active
                        .range(bounds.clone())
                        .rev(),
                    classification
                        .live_running_roots_by_active
                        .range(bounds)
                        .rev(),
                    true,
                );
                for key in iter {
                    let Some(entry) = index.get(key.id()) else {
                        continue;
                    };
                    if entry.info.parent_id.is_none()
                        && !classification.is_waiting(entry, index)
                        && filter.matches(entry, index, classification)
                    {
                        out.push(Arc::clone(entry));
                        if out.len() >= take {
                            return out;
                        }
                    }
                }
            }
        }
    }

    if !child_only && (filter.status.is_none() || filter.status == Some(3)) {
        let waiting_total = index.reviews.roots_with_open_reviews_by_active.len()
            + classification.live_waiting_roots_by_active.len();
        if waiting_total > 0 {
            let bucket_before = (start_bucket == 0).then_some(before);
            let bounds = backward_active_bounds(bucket_before);
            if scope.len() < waiting_total {
                for key in scope.by_active_time.range(bounds).rev() {
                    let Some(entry) = index.get(key.id()) else {
                        continue;
                    };
                    if entry.info.parent_id.is_none()
                        && classification.is_waiting(entry, index)
                        && filter.matches(entry, index, classification)
                    {
                        out.push(Arc::clone(entry));
                        if out.len() >= take {
                            return out;
                        }
                    }
                }
            } else {
                let iter = MergeSorted::new(
                    index
                        .reviews
                        .roots_with_open_reviews_by_active
                        .range(bounds.clone())
                        .rev(),
                    classification
                        .live_waiting_roots_by_active
                        .range(bounds)
                        .rev(),
                    true,
                );
                for key in iter {
                    let Some(entry) = index.get(key.id()) else {
                        continue;
                    };
                    if entry.info.parent_id.is_none()
                        && filter.matches(entry, index, classification)
                    {
                        out.push(Arc::clone(entry));
                        if out.len() >= take {
                            return out;
                        }
                    }
                }
            }
        }
    }
    out
}

fn active_bucket_of_key(key: &Key) -> u8 {
    if key.waiting {
        0
    } else if key.running {
        1
    } else {
        2
    }
}

fn compare_active_within_bucket(entry: &SessionEntry, key: &Key) -> Ordering {
    key.active
        .cmp(&entry.active)
        .then_with(|| entry.id_text.cmp(&key.id))
}

fn compare_active_key_to_cursor(active_key: &ActiveTimeKey, cursor: &Key) -> Ordering {
    cursor
        .active
        .cmp(&active_key.active)
        .then_with(|| active_key.id_text().cmp(cursor.id.as_str()))
}

fn finalize_page(
    mut collected: Vec<Arc<SessionEntry>>,
    anchor: Option<&Anchor>,
    limit: usize,
    key: impl Fn(&SessionEntry) -> Key,
) -> Page {
    let has_more = collected.len() > limit;
    collected.truncate(limit);
    let key_of = |entry: &Arc<SessionEntry>| key(entry.as_ref());
    match anchor {
        None => {
            let next = has_more.then(|| collected.last().map(key_of)).flatten();
            Page {
                items: collected,
                previous: None,
                next,
            }
        }
        Some(anchor) if anchor.previous => {
            collected.reverse();
            let previous = has_more.then(|| collected.first().map(key_of)).flatten();
            let next = collected.last().map(key_of);
            Page {
                items: collected,
                previous,
                next,
            }
        }
        Some(_) => {
            let previous = collected.first().map(key_of);
            let next = has_more.then(|| collected.last().map(key_of)).flatten();
            Page {
                items: collected,
                previous,
                next,
            }
        }
    }
}

fn local(
    invocation: &Invocation,
    request: v5::SessionListRequest,
) -> Result<v5::SessionListResult, Failure> {
    let core = invocation.core()?;
    let limit = request
        .query
        .limit
        .map_or(DEFAULT_LIMIT, |limit| limit as usize);
    let query = match &request.query.cursor {
        Some(cursor) => cursor::decode_list(
            &convert::domain(cursor)?
                .to_utf8()
                .map_err(|_| Failure::InvalidCursor("Invalid cursor".into()))?,
            limits::INLINE_BODY_BYTES as usize,
        )?,
        None => local_query(&request.query)?,
    };
    let sessions = core
        .sessions
        .list(&Query {
            limit: Some(limit),
            ..query.clone()
        })
        .map_err(index_failure)?;
    let link = |info: &session::Info, direction: &str| -> Result<v5::LosslessString, Failure> {
        let anchor = session::ListAnchor {
            id: info.id.clone(),
            time: Finite::new(info.time.updated.epoch_millis() as f64)
                .map_err(|_| unrepresentable())?,
            direction: direction.into(),
        };
        Ok(convert::text(&cursor::encode_list(&query, &anchor)))
    };
    Ok(v5::SessionListResult {
        data: v5::SessionsResponse {
            cursor: v5::SessionsResponseCursor {
                previous: sessions
                    .first()
                    .map(|info| link(info, "previous"))
                    .transpose()?,
                next: sessions.last().map(|info| link(info, "next")).transpose()?,
            },
            data: v5::SessionsResponseData {
                items: sessions
                    .iter()
                    .map(convert::session_info)
                    .collect::<Result<_, _>>()
                    .map_err(|_| unrepresentable())?,
            },
            status: None,
            stale: None,
        },
    })
}

fn local_query(query: &v5::SessionsQuery) -> Result<Query, Failure> {
    let directory = query
        .directory
        .as_ref()
        .map(convert::identifier::<AbsolutePath>)
        .transpose()?;
    let project = query
        .project
        .as_ref()
        .map(convert::identifier::<ProjectId>)
        .transpose()?;
    let scope = match (directory, project) {
        (Some(directory), _) => Scope::Directory(directory.as_lossless().clone()),
        (None, Some(project)) => Scope::Project(project.as_lossless().clone()),
        (None, None) => Scope::All,
    };
    let parent = match query
        .parent_id
        .as_ref()
        .and_then(|parent| parent.kind.as_ref())
    {
        Some(v5::sessions_query_parent_id::Kind::Value1(id)) => {
            Some(Parent::Child(convert::identifier::<session::Id>(id)?))
        }
        Some(v5::sessions_query_parent_id::Kind::Clear(_)) => Some(Parent::Root),
        None => None,
    };
    let order = match query.order.map(v5::SessionsQueryOrder::try_from) {
        Some(Ok(v5::SessionsQueryOrder::SessionsqueryOrderAsc)) => Order::Ascending,
        Some(Ok(v5::SessionsQueryOrder::SessionsqueryOrderDesc)) | None => Order::Descending,
        Some(_) => return Err(Failure::Invalid("invalid order".into())),
    };
    Ok(Query {
        scope,
        workspace: query
            .workspace
            .as_ref()
            .map(convert::identifier::<WorkspaceId>)
            .transpose()?
            .map(|workspace| workspace.as_lossless().clone()),
        search: query.search.as_ref().map(convert::domain).transpose()?,
        parent,
        background: background(query)?,
        order,
        limit: None,
        anchor: None,
    })
}

fn background(query: &v5::SessionsQuery) -> Result<Background, Failure> {
    match query.background.map(v5::SessionsQueryBackground::try_from) {
        None | Some(Ok(v5::SessionsQueryBackground::SessionsqueryBackgroundInclude)) => {
            Ok(Background::Include)
        }
        Some(Ok(v5::SessionsQueryBackground::SessionsqueryBackgroundExclude)) => {
            Ok(Background::Exclude)
        }
        Some(_) => Err(Failure::Invalid("invalid background".into())),
    }
}

fn encode_anchor(
    key: &Key,
    direction: &str,
    sort: Sort,
    epoch: Option<&str>,
) -> Result<String, Failure> {
    let mut object = JsonObject::new();
    object.insert("id".into(), JsonValue::String(key.id.clone().into()));
    object.insert(
        "time".into(),
        JsonValue::Number(if sort == Sort::Active {
            key.active
        } else {
            key.updated
        } as f64),
    );
    object.insert("direction".into(), JsonValue::String(direction.into()));
    if sort == Sort::Pinned {
        object.insert(
            "pinned".into(),
            key.pinned
                .map_or(JsonValue::Null, |pinned| JsonValue::Number(pinned as f64)),
        );
    }
    if sort == Sort::Active {
        object.insert("running".into(), JsonValue::Bool(key.running));
        object.insert("waiting".into(), JsonValue::Bool(key.waiting));
        object.insert(
            "epoch".into(),
            JsonValue::String(epoch.ok_or_else(|| invalid_cursor(()))?.into()),
        );
    }
    Ok(base64url(
        stringify_json(&JsonValue::Object(object)).as_bytes(),
    ))
}

fn decode_anchor(value: &str, sort: Sort) -> Result<Anchor, Failure> {
    let bytes = unbase64url(value).ok_or_else(|| invalid_cursor(()))?;
    let value =
        parse_json(std::str::from_utf8(&bytes).map_err(invalid_cursor)?).map_err(invalid_cursor)?;
    let JsonValue::Object(object) = value else {
        return Err(invalid_cursor(()));
    };
    let string = |name: &str| match object.get(&name.into()) {
        Some(JsonValue::String(value)) => Some(convert::readable(value)),
        _ => None,
    };
    let number = |name: &str| match object.get(&name.into()) {
        Some(JsonValue::Number(value)) if value.fract() == 0.0 => Some(*value as i64),
        _ => None,
    };
    let id = string("id").ok_or_else(|| invalid_cursor(()))?;
    let time = number("time").ok_or_else(|| invalid_cursor(()))?;
    let previous = match string("direction").as_deref() {
        Some("previous") => true,
        Some("next") => false,
        _ => return Err(invalid_cursor(())),
    };
    let pinned = match object.get(&"pinned".into()) {
        None => None,
        Some(JsonValue::Null) => Some(None),
        Some(JsonValue::Number(value)) if value.fract() == 0.0 => Some(Some(*value as i64)),
        Some(_) => return Err(invalid_cursor(())),
    };
    if sort == Sort::Pinned && pinned.is_none() {
        return Err(invalid_cursor(()));
    }
    let running = match object.get(&"running".into()) {
        None => None,
        Some(JsonValue::Bool(value)) => Some(*value),
        Some(_) => return Err(invalid_cursor(())),
    };
    if sort == Sort::Active && running.is_none() {
        return Err(invalid_cursor(()));
    }
    let waiting = match object.get(&"waiting".into()) {
        None => None,
        Some(JsonValue::Bool(value)) => Some(*value),
        Some(_) => return Err(invalid_cursor(())),
    };
    let epoch = match string("epoch") {
        Some(epoch)
            if epoch.len() == 64
                && epoch
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)) =>
        {
            Some(epoch)
        }
        None if object.get(&"epoch".into()).is_none() => None,
        _ => return Err(invalid_cursor(())),
    };
    if sort == Sort::Active && (waiting.is_none() || epoch.is_none()) {
        return Err(invalid_cursor(()));
    }
    Ok(Anchor {
        key: Key {
            id,
            updated: time,
            active: time,
            pinned: pinned.unwrap_or_default(),
            running: running.unwrap_or_default(),
            waiting: waiting.unwrap_or_default(),
        },
        previous,
        epoch,
    })
}

fn base64url(bytes: &[u8]) -> String {
    let mut output = String::new();
    let mut accumulator = 0u32;
    let mut bits = 0;
    for byte in bytes {
        accumulator = (accumulator << 8) | u32::from(*byte);
        bits += 8;
        while bits >= 6 {
            bits -= 6;
            output.push(ALPHABET[((accumulator >> bits) & 63) as usize] as char);
        }
    }
    if bits > 0 {
        output.push(ALPHABET[((accumulator << (6 - bits)) & 63) as usize] as char);
    }
    output
}

fn unbase64url(value: &str) -> Option<Vec<u8>> {
    if value.is_empty() || value.len() > MAX_CURSOR_BYTES {
        return None;
    }
    let mut accumulator = 0u32;
    let mut bits = 0;
    let mut bytes = Vec::new();
    for byte in value.bytes() {
        let index = ALPHABET.iter().position(|item| *item == byte)? as u32;
        accumulator = (accumulator << 6) | index;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((accumulator >> bits) as u8);
        }
    }
    (base64url(&bytes) == value).then_some(bytes)
}

fn invalid_cursor<E>(_: E) -> Failure {
    Failure::InvalidCursor("Invalid cursor".into())
}

/// Maps a Session index read error. A recovering projection is a typed,
/// retryable service unavailability, never stale data or a generic store error.
pub(crate) fn index_failure(error: Error) -> Failure {
    if index::is_recovering(&error) {
        return Failure::ServiceUnavailable {
            service: "session_index",
            message: "The Session index is recovering. Retry shortly.".into(),
        };
    }
    Failure::Unavailable("Session store unavailable".into())
}

fn unrepresentable() -> Failure {
    Failure::Unavailable("stored Session is not representable on the wire".into())
}

#[cfg(test)]
mod tests {
    use super::{Error, Failure, index, index_failure};

    #[test]
    fn recovering_index_reads_fail_as_typed_service_unavailability() {
        assert_eq!(
            index_failure(index::recovering()),
            Failure::ServiceUnavailable {
                service: "session_index",
                message: "The Session index is recovering. Retry shortly.".into(),
            }
        );
        assert_eq!(
            index_failure(Error::SnapshotLimit),
            Failure::Unavailable("Session store unavailable".into())
        );
    }
}
