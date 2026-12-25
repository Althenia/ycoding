use crate::{
    convert,
    dispatch::{Failure, Invocation},
    remote_derived::target,
};
use prost::Message;
use std::{cmp::Ordering, ops::Bound, sync::Arc};
use ycoding_core::session::{
    cow_btree::CowBTreeSet,
    index::{
        self, ActiveTimeKey, ActivityPartition, PinnedKey, ScopeOrders, SessionEntry,
        SessionIndexSnapshot, UpdatedKey,
    },
    list::Background,
    prompt_cache::sha256,
};
use ycoding_core::ycoding_schema::{
    JsonObject, JsonValue, LosslessString, parse_json, session, stringify_json,
};
use ycoding_core::ycoding_store::Error;
use ycoding_protocol::{decode_strict, limits, v5};

const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 200;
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

struct Cursor {
    id: String,
    time: i64,
    previous: bool,
    pinned: Option<Option<i64>>,
    running: Option<bool>,
    waiting: Option<bool>,
    epoch: Option<String>,
    filters: v5::SessionsQuery,
}

impl Cursor {
    fn anchor(self, sort: Sort) -> Result<Anchor, Failure> {
        let incomplete = match sort {
            Sort::Ascending | Sort::Descending => false,
            Sort::Pinned => self.pinned.is_none(),
            Sort::Active => {
                self.running.is_none() || self.waiting.is_none() || self.epoch.is_none()
            }
        };
        if incomplete {
            return Err(invalid_cursor(()));
        }
        Ok(Anchor {
            key: Key {
                id: self.id,
                updated: self.time,
                active: self.time,
                pinned: self.pinned.unwrap_or_default(),
                running: self.running.unwrap_or_default(),
                waiting: self.waiting.unwrap_or_default(),
            },
            previous: self.previous,
            epoch: self.epoch,
        })
    }
}

#[derive(Default)]
struct Classification {
    activity: Arc<ActivityPartition>,
}

impl Classification {
    fn of(index: &SessionIndexSnapshot) -> Self {
        Self {
            activity: Arc::clone(&index.activity),
        }
    }

    fn is_running(&self, entry: &SessionEntry, _: &SessionIndexSnapshot) -> bool {
        let id = entry.info.id.as_lossless();
        if entry.info.parent_id.is_none() {
            self.activity.running_roots.contains(id)
        } else {
            self.activity.running.contains(id)
        }
    }

    fn is_waiting(&self, entry: &SessionEntry, _: &SessionIndexSnapshot) -> bool {
        entry.info.parent_id.is_none()
            && self
                .activity
                .waiting_roots
                .contains(entry.info.id.as_lossless())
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
    Id(LosslessString),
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
            WorkspaceFilter::Id(id) => {
                if entry
                    .info
                    .location
                    .workspace_id
                    .as_ref()
                    .map(|workspace| workspace.as_lossless())
                    != Some(id)
                {
                    return false;
                }
            }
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
    let core = invocation.core()?;
    let request = request.query;
    let limit = match request.limit {
        None => DEFAULT_LIMIT,
        Some(limit) if (1..=MAX_LIMIT as u64).contains(&limit) => limit as usize,
        Some(_) => return Err(Failure::Invalid("invalid limit".into())),
    };
    let cursor = match &request.cursor {
        Some(cursor) => Some(decode_cursor(
            &convert::domain(cursor)?.to_utf8().map_err(invalid_cursor)?,
        )?),
        None => None,
    };
    let query = &filters(&request, cursor.as_ref().map(|cursor| &cursor.filters));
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
    let anchor = cursor.map(|cursor| cursor.anchor(sort)).transpose()?;
    if (request.around.is_some() || request.before.is_some())
        && (sort != Sort::Active || anchor.is_some() || request.around.is_none())
    {
        return Err(Failure::Invalid("invalid Session window".into()));
    }
    if request.before.is_some_and(|before| before >= limit as u64) {
        return Err(Failure::Invalid("invalid before".into()));
    }
    let around = request
        .around
        .as_ref()
        .map(convert::identifier::<session::Id>)
        .transpose()?;
    let workspace = match query.workspace.as_ref().map(convert::domain).transpose()? {
        None => WorkspaceFilter::Any,
        Some(id) if !invocation.remote => {
            if id.is_empty() {
                WorkspaceFilter::Any
            } else {
                WorkspaceFilter::Id(id)
            }
        }
        Some(token) => match target::workspace_lookup_async(core, &token, true).await? {
            Some(candidate) => WorkspaceFilter::Exact {
                project: candidate.project,
                directory: candidate.directory,
                workspace: candidate.workspace,
            },
            None => WorkspaceFilter::Missing,
        },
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
        Classification::of(&index)
    } else {
        Classification::default()
    };
    let epoch = (sort == Sort::Active).then(|| active_epoch(query, &index, &filter));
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
                        request.before.unwrap_or_default() as usize,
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
                        .activity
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
                    .map(|key| encode_cursor(&key, "previous", sort, epoch.as_deref(), query))
                    .transpose()?
                    .map(|value| convert::text(&value)),
                next: next
                    .map(|key| encode_cursor(&key, "next", sort, epoch.as_deref(), query))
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

fn select_scope_orders<'a>(
    index: &'a SessionIndexSnapshot,
    filter: &Filter,
) -> Option<&'a ScopeOrders> {
    let mut best = &index.orders.global;
    match &filter.workspace {
        WorkspaceFilter::Any => {}
        WorkspaceFilter::Missing => return None,
        WorkspaceFilter::Id(id) => {
            let by_ws = index.scope_orders_for_workspace(id)?;
            if by_ws.len() < best.len() {
                best = by_ws;
            }
        }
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

fn active_epoch(
    filters: &v5::SessionsQuery,
    index: &SessionIndexSnapshot,
    filter: &Filter,
) -> String {
    let scope_revision = match (&filter.workspace, &filter.directory, &filter.project) {
        (WorkspaceFilter::Missing, _, _) => 0,
        (WorkspaceFilter::Exact { directory, .. }, _, _) => {
            index.normalized_directory_active_revision(directory)
        }
        (_, Some(directory), _) => index.directory_active_revision(directory),
        (_, None, Some(project)) => index.project_active_revision(project),
        (WorkspaceFilter::Any | WorkspaceFilter::Id(_), None, None) => index.active_order_revision,
    };
    sha256(&format!(
        "v4\0{}\0{}\0{}",
        index.boot_epoch,
        base64url(&filters.encode_to_vec()),
        scope_revision
    ))
}

/// The filters a page was read with, in canonical form: fields the request
/// omits fall back to the followed cursor's, and default values are dropped so
/// an omitted and an explicit default produce the same cursor and epoch.
fn filters(request: &v5::SessionsQuery, carried: Option<&v5::SessionsQuery>) -> v5::SessionsQuery {
    fn pick<T: Clone>(own: &Option<T>, carried: Option<&Option<T>>) -> Option<T> {
        own.clone().or_else(|| carried.cloned().flatten())
    }
    v5::SessionsQuery {
        workspace: pick(&request.workspace, carried.map(|query| &query.workspace)),
        limit: None,
        order: pick(&request.order, carried.map(|query| &query.order))
            .filter(|order| *order != v5::SessionsQueryOrder::SessionsqueryOrderDesc as i32),
        search: pick(&request.search, carried.map(|query| &query.search)),
        parent_id: pick(&request.parent_id, carried.map(|query| &query.parent_id)),
        pinned: pick(&request.pinned, carried.map(|query| &query.pinned)),
        directory: pick(&request.directory, carried.map(|query| &query.directory)),
        project: pick(&request.project, carried.map(|query| &query.project)),
        subpath: pick(&request.subpath, carried.map(|query| &query.subpath)),
        cursor: None,
        status: pick(&request.status, carried.map(|query| &query.status))
            .filter(|status| *status != 0),
        search_fields: pick(
            &request.search_fields,
            carried.map(|query| &query.search_fields),
        )
        .filter(|fields| *fields != 0),
        around: None,
        before: None,
        background: pick(&request.background, carried.map(|query| &query.background)).filter(
            |background| {
                *background != v5::SessionsQueryBackground::SessionsqueryBackgroundInclude as i32
            },
        ),
    }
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
    if !backward {
        let mut scan_unpinned = true;
        match anchor {
            None => {
                for key in scope.by_pinned.iter() {
                    let Some(entry) = index.get(key.id()) else {
                        continue;
                    };
                    if filter.matches(entry, index, classification) {
                        collected.push(Arc::clone(entry));
                        if collected.len() > limit {
                            scan_unpinned = false;
                            break;
                        }
                    }
                }
            }
            Some(anchor) if anchor.key.pinned.is_some() => {
                let anchor_key =
                    PinnedKey::bound(anchor.key.pinned, anchor.key.updated, &anchor.key.id);
                for key in scope
                    .by_pinned
                    .range((Bound::Included(anchor_key.clone()), Bound::Unbounded))
                {
                    if cmp_pinned_position(key, &anchor_key) != Ordering::Greater {
                        continue;
                    }
                    let Some(entry) = index.get(key.id()) else {
                        continue;
                    };
                    if filter.matches(entry, index, classification) {
                        collected.push(Arc::clone(entry));
                        if collected.len() > limit {
                            scan_unpinned = false;
                            break;
                        }
                    }
                }
            }
            Some(_) => {}
        }
        if scan_unpinned {
            let upper = match anchor {
                Some(anchor) if anchor.key.pinned.is_none() => {
                    Bound::Excluded(UpdatedKey::lower_bound(anchor.key.updated, &anchor.key.id))
                }
                _ => Bound::Unbounded,
            };
            for key in scope.by_updated.range((Bound::Unbounded, upper)).rev() {
                let Some(entry) = index.get(key.id()) else {
                    continue;
                };
                if entry.pinned.is_some() {
                    continue;
                }
                if filter.matches(entry, index, classification) {
                    collected.push(Arc::clone(entry));
                    if collected.len() > limit {
                        break;
                    }
                }
            }
        }
    } else {
        match anchor {
            Some(anchor) if anchor.key.pinned.is_some() => {
                let anchor_key =
                    PinnedKey::bound(anchor.key.pinned, anchor.key.updated, &anchor.key.id);
                for key in scope
                    .by_pinned
                    .range((Bound::Unbounded, Bound::Excluded(anchor_key)))
                    .rev()
                {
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
            Some(anchor) => {
                let lower =
                    Bound::Included(UpdatedKey::lower_bound(anchor.key.updated, &anchor.key.id));
                for key in scope.by_updated.range((lower, Bound::Unbounded)) {
                    if (key.updated, key.id_text()) <= (anchor.key.updated, anchor.key.id.as_str())
                    {
                        continue;
                    }
                    let Some(entry) = index.get(key.id()) else {
                        continue;
                    };
                    if entry.pinned.is_some() {
                        continue;
                    }
                    if filter.matches(entry, index, classification) {
                        collected.push(Arc::clone(entry));
                        if collected.len() > limit {
                            break;
                        }
                    }
                }
                if collected.len() <= limit {
                    for key in scope.by_pinned.iter().rev() {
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
            }
            None => {}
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
            Bound::Included(ActiveTimeKey::bound(key.active, &format!("{}\0", key.id))),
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

fn active_tail_order<'a>(
    scope: &'a ScopeOrders,
    filter: &Filter,
    classification: &'a Classification,
) -> Option<&'a CowBTreeSet<ActiveTimeKey>> {
    if filter.status != Some(1) {
        return Some(&scope.by_active_time);
    }
    let activity = &classification.activity;
    let running = match &filter.parent {
        ParentFilter::Child { raw, .. } if raw.as_str().is_some() => {
            activity.running_children_by_parent.get(raw)?
        }
        _ => &activity.running_children_by_active,
    };
    Some(if scope.len() < running.len() {
        &scope.by_active_time
    } else {
        running
    })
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
        let waiting_total = classification.activity.waiting_roots_by_active.len();
        if waiting_total > 0 {
            let bounds = forward_active_bounds(after);
            if scope.len() < waiting_total {
                for key in scope.by_active_time.range(bounds) {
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
                let iter = classification
                    .activity
                    .waiting_roots_by_active
                    .range(bounds);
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

    if start_bucket <= 1 && !child_only && (filter.status.is_none() || filter.status == Some(1)) {
        let running_total = classification.activity.running_roots_by_active.len();
        if running_total > 0 {
            let bucket_after = (start_bucket == 1).then_some(after).flatten();
            let bounds = forward_active_bounds(bucket_after);
            if scope.len() < running_total {
                for key in scope.by_active_time.range(bounds) {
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
                let iter = classification
                    .activity
                    .running_roots_by_active
                    .range(bounds);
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

    let include_idle_bucket = filter.status != Some(3)
        && !(filter.status == Some(1) && filter.parent == ParentFilter::Root);
    if include_idle_bucket && let Some(order) = active_tail_order(scope, filter, classification) {
        let bucket_after = (start_bucket == 2).then_some(after).flatten();
        for key in order.range(forward_active_bounds(bucket_after)) {
            #[cfg(test)]
            tests::advance(false, std::ptr::eq(order, &scope.by_active_time));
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

    if start_bucket == 2
        && include_idle_bucket
        && let Some(order) = active_tail_order(scope, filter, classification)
    {
        let bounds = backward_active_bounds(Some(before));
        for key in order.range(bounds).rev() {
            #[cfg(test)]
            tests::advance(true, std::ptr::eq(order, &scope.by_active_time));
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

    if start_bucket >= 1 && !child_only && (filter.status.is_none() || filter.status == Some(1)) {
        let running_total = classification.activity.running_roots_by_active.len();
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
                let iter = classification
                    .activity
                    .running_roots_by_active
                    .range(bounds)
                    .rev();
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
        let waiting_total = classification.activity.waiting_roots_by_active.len();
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
                let iter = classification
                    .activity
                    .waiting_roots_by_active
                    .range(bounds)
                    .rev();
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

fn encode_cursor(
    key: &Key,
    direction: &str,
    sort: Sort,
    epoch: Option<&str>,
    filters: &v5::SessionsQuery,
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
    object.insert(
        "query".into(),
        JsonValue::String(base64url(&filters.encode_to_vec()).into()),
    );
    Ok(base64url(
        stringify_json(&JsonValue::Object(object)).as_bytes(),
    ))
}

fn decode_cursor(value: &str) -> Result<Cursor, Failure> {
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
    let flag = |name: &str| match object.get(&name.into()) {
        None => Ok(None),
        Some(JsonValue::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(invalid_cursor(())),
    };
    let running = flag("running")?;
    let waiting = flag("waiting")?;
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
    let filters = string("query")
        .and_then(|query| unbase64url(&query))
        .and_then(|bytes| decode_strict::<v5::SessionsQuery>(&bytes).ok())
        .filter(|query| {
            query.cursor.is_none()
                && query.limit.is_none()
                && query.around.is_none()
                && query.before.is_none()
        })
        .ok_or_else(|| invalid_cursor(()))?;
    Ok(Cursor {
        id,
        time,
        previous,
        pinned,
        running,
        waiting,
        epoch,
        filters,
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
    if value.is_empty() || value.len() > limits::INLINE_BODY_BYTES as usize {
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
    use super::*;

    async fn recovered_index(
        sessions: &ycoding_core::session::store::Service,
    ) -> std::sync::Arc<index::SessionIndexSnapshot> {
        ycoding_core::exec::timeout(std::time::Duration::from_secs(60), async {
            loop {
                match sessions.index_snapshot() {
                    Ok(snapshot) => return snapshot,
                    Err(error) if index::is_recovering(&error) => {
                        ycoding_core::exec::sleep(std::time::Duration::from_millis(10)).await;
                    }
                    Err(error) => panic!("{error:?}"),
                }
            }
        })
        .await
        .expect("the Session index finishes recovering")
    }

    thread_local! {
        static ADVANCES: std::cell::Cell<[usize; 2]> = const { std::cell::Cell::new([0; 2]) };
        static FALLBACK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    pub(super) fn advance(backward: bool, scope_fallback: bool) {
        if scope_fallback {
            FALLBACK.set(FALLBACK.get() + 1);
        }
        let mut counts = ADVANCES.get();
        counts[usize::from(backward)] += 1;
        ADVANCES.set(counts);
    }

    #[compio::test]
    async fn active_child_windows_stop_at_the_page_lookahead_in_both_directions() {
        use ycoding_core::ycoding_store::{KeyPart, session::SessionTable, tuple_key};

        let fixture = crate::production::tests::fixture("{}", "{}");
        let sessions = fixture.sessions();
        fixture
            .client()
            .submit(|tx| {
                let mut child = tx
                    .get::<SessionTable>(&tuple_key(&[KeyPart::String(&"ses_one".into())]))?
                    .unwrap();
                child.parent_id = Some(child.id.clone());
                for n in 0..3072 {
                    child.id = format!("ses_page_{n:04}").into();
                    child.time_active = Some(4096 - n / 2);
                    SessionTable::insert(tx, &child)?;
                }
                child.id = "ses_other_parent".into();
                child.parent_id = None;
                SessionTable::insert(tx, &child)?;
                child.parent_id = Some(child.id.clone());
                for n in 0..512 {
                    child.id = format!("ses_other_{n:04}").into();
                    child.time_active = Some(3500 - n / 2);
                    SessionTable::insert(tx, &child)?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        let source = sessions.live_source(index::Live::Running);
        source.publish((0..20).map(|n| format!("ses_page_{n:04}").into()).collect());
        let index = recovered_index(&sessions).await;
        let classification = Classification::of(&index);
        let filter = Filter {
            workspace: WorkspaceFilter::Any,
            directory: None,
            project: None,
            parent: ParentFilter::Child {
                raw: "ses_one".into(),
                readable: "ses_one".into(),
            },
            background: Background::Include,
            status: Some(1),
            needle: None,
            summary: false,
        };
        let scope = select_scope_orders(&index, &filter).unwrap();
        let page = |anchor: Option<Anchor>| {
            ADVANCES.set([0; 2]);
            FALLBACK.set(0);
            let page = paginate_active(&index, scope, &filter, &classification, anchor.as_ref(), 2);
            (page, ADVANCES.get(), FALLBACK.get())
        };
        let (first, first_cost, first_scan) = page(None);
        let (next, next_cost, next_scan) = page(Some(Anchor {
            key: first.next.unwrap(),
            previous: false,
            epoch: None,
        }));
        let ids = |page: &Page| {
            page.items
                .iter()
                .map(|row| row.id_text.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&next), ["ses_page_0002", "ses_page_0003"]);
        let (back, back_cost, back_scan) = page(Some(Anchor {
            key: next.previous.unwrap(),
            previous: true,
            epoch: None,
        }));
        assert_eq!(ids(&back), ["ses_page_0000", "ses_page_0001"]);

        source.publish(
            [0, 1, 2, 1536, 3069, 3070, 3071]
                .map(|n| format!("ses_page_{n:04}").into())
                .into_iter()
                .chain((0..512).map(|n| format!("ses_other_{n:04}").into()))
                .collect(),
        );
        let index = recovered_index(&sessions).await;
        let classification = Classification::of(&index);
        let scope = select_scope_orders(&index, &filter).unwrap();
        ADVANCES.set([0; 2]);
        FALLBACK.set(0);
        let window = paginate_active_around(
            &index,
            scope,
            &filter,
            &classification,
            &session::Id::new("ses_page_1536").unwrap(),
            2,
            5,
        );
        assert_eq!(
            ids(&window),
            [
                "ses_page_0001",
                "ses_page_0002",
                "ses_page_1536",
                "ses_page_3069",
                "ses_page_3070"
            ]
        );
        assert!(window.previous.is_some() && window.next.is_some());
        assert_eq!((ADVANCES.get(), FALLBACK.get()), ([3, 3], 0));
        assert_eq!((first_cost, first_scan), ([3, 0], 0));
        assert_eq!((next_cost, next_scan), ([3, 0], 0));
        assert_eq!((back_cost, back_scan), ([0, 2], 0));

        fixture
            .client()
            .submit(|tx| {
                let mut child = tx
                    .get::<SessionTable>(&tuple_key(&[KeyPart::String(&"ses_page_3071".into())]))?
                    .unwrap();
                child.time_active = Some(5000);
                SessionTable::put(tx, &child)
            })
            .unwrap()
            .await
            .unwrap();
        let updated = recovered_index(&sessions).await;
        let page = paginate_active(
            &updated,
            select_scope_orders(&updated, &filter).unwrap(),
            &filter,
            &Classification::of(&updated),
            None,
            2,
        );
        assert_eq!(ids(&page), ["ses_page_3071", "ses_page_0000"]);
    }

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

    #[compio::test]
    async fn sparse_pinned_pagination_preserves_order_and_cursors_across_boundary() {
        use ycoding_core::ycoding_store::{KeyPart, session::SessionTable, tuple_key};

        let fixture = crate::production::tests::fixture("{}", "{}");
        let sessions = fixture.sessions();
        fixture
            .client()
            .submit(|tx| {
                let template = tx
                    .get::<SessionTable>(&tuple_key(&[KeyPart::String(&"ses_one".into())]))?
                    .unwrap();
                tx.delete::<SessionTable>(&tuple_key(&[KeyPart::String(&"ses_one".into())]))?;
                let specs = [
                    ("ses_pin_a", Some(10), 100),
                    ("ses_pin_b", Some(10), 200),
                    ("ses_pin_c", Some(20), 50),
                    ("ses_unpin_a", None, 400),
                    ("ses_unpin_b", None, 400),
                    ("ses_unpin_c", None, 300),
                    ("ses_unpin_d", None, 200),
                ];
                for (id, pinned, updated) in specs {
                    let mut row = template.clone();
                    row.id = id.into();
                    row.time_pinned = pinned;
                    row.time_updated = updated;
                    row.time_active = Some(updated);
                    SessionTable::insert(tx, &row)?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();

        let index = recovered_index(&sessions).await;
        let filter = Filter {
            workspace: WorkspaceFilter::Any,
            directory: None,
            project: None,
            parent: ParentFilter::Any,
            background: Background::Include,
            status: None,
            needle: None,
            summary: false,
        };
        let classification = Classification::default();
        assert_eq!(
            index.orders.global.by_pinned.len(),
            3,
            "sparse by_pinned must hold only the 3 pinned sessions"
        );

        let expected = vec![
            "ses_pin_b",
            "ses_pin_a",
            "ses_pin_c",
            "ses_unpin_b",
            "ses_unpin_a",
            "ses_unpin_c",
            "ses_unpin_d",
        ];
        let ids = |page: &Page| {
            page.items
                .iter()
                .map(|row| row.id_text.clone())
                .collect::<Vec<_>>()
        };

        let mut forward = Vec::new();
        let mut cursor = None;
        let last = loop {
            let mut page = paginate_pinned(&index, &filter, &classification, cursor.as_ref(), 2);
            forward.extend(ids(&page));
            let Some(key) = page.next.take() else {
                break page;
            };
            cursor = Some(Anchor {
                key,
                previous: false,
                epoch: None,
            });
        };
        assert_eq!(forward, expected);

        let mut backward = ids(&last);
        let mut prev_cursor = last.previous.map(|key| Anchor {
            key,
            previous: true,
            epoch: None,
        });
        while let Some(anchor) = prev_cursor {
            let page = paginate_pinned(&index, &filter, &classification, Some(&anchor), 2);
            let mut page_ids = ids(&page);
            page_ids.extend(backward);
            backward = page_ids;
            prev_cursor = page.previous.map(|key| Anchor {
                key,
                previous: true,
                epoch: None,
            });
        }
        assert_eq!(backward, expected);
    }
}
