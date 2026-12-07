use crate::{
    convert, cursor,
    dispatch::{Failure, Invocation},
    remote_derived::target,
};
use std::{
    cmp::{Ordering, Reverse},
    collections::BTreeSet,
    ops::Bound,
    sync::Arc,
};
use ycoding_core::session::{
    index::{SessionEntry, SessionIndexSnapshot},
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
    running_roots: BTreeSet<LosslessString>,
    waiting_roots: BTreeSet<LosslessString>,
    lost_roots: BTreeSet<LosslessString>,
}

impl Classification {
    fn is_running(&self, entry: &SessionEntry) -> bool {
        if entry.info.parent_id.is_none() {
            self.running_roots.contains(entry.info.id.as_lossless())
        } else {
            self.running_ids.contains(entry.info.id.as_lossless())
        }
    }

    fn is_waiting(&self, entry: &SessionEntry) -> bool {
        entry.info.parent_id.is_none() && self.waiting_roots.contains(entry.info.id.as_lossless())
    }

    fn key(&self, entry: &SessionEntry) -> Key {
        let waiting = self.is_waiting(entry);
        let running = entry.info.parent_id.is_none() && self.is_running(entry) && !waiting;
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
    Child(String),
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
            ParentFilter::Child(expected) => {
                if entry
                    .info
                    .parent_id
                    .as_ref()
                    .map(|id| convert::readable(id.as_lossless()))
                    .as_deref()
                    != Some(expected.as_str())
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

    fn matches(&self, entry: &SessionEntry, classification: &Classification) -> bool {
        if !self.matches_base(entry) {
            return false;
        }
        match self.status {
            None => true,
            Some(1) => classification.is_running(entry) && !classification.is_waiting(entry),
            Some(2) => {
                !classification.is_running(entry)
                    && !classification.is_waiting(entry)
                    && !entry.archived
            }
            Some(3) => classification.is_waiting(entry),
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
            ParentFilter::Child(convert::readable(&convert::domain(id)?))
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
    let index = core
        .sessions
        .index_snapshot()
        .map_err(|_| Failure::Unavailable("Session store unavailable".into()))?;
    let classified = sort == Sort::Active || status.is_some();
    let classification = if classified {
        classify(core, &index)?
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
            let buckets = ActiveBuckets::build(&index, &filter, &classification);
            if let Some(around) = around {
                buckets.paginate_around(
                    &index,
                    &filter,
                    &classification,
                    &around,
                    query.before.unwrap_or_default() as usize,
                    limit,
                )
            } else {
                buckets.paginate(&index, &filter, &classification, anchor.as_ref(), limit)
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
                    && !classification.is_waiting(entry)
            })
            .map(|entry| entry.id_text.clone())
            .collect::<Vec<_>>();
        v5::Status {
            running: page
                .iter()
                .filter(|entry| classification.is_running(entry))
                .map(|entry| entry.id_text.clone())
                .collect(),
            attention: page
                .iter()
                .filter(|entry| {
                    classification.is_waiting(entry) || loss_only.contains(&entry.id_text)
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

fn classify(core: &crate::Core, index: &SessionIndexSnapshot) -> Result<Classification, Failure> {
    let work = outstanding::read(
        &core.sessions,
        &core.orchestration,
        core.execution.jobs(),
        &core.execution.active(),
        false,
    )
    .map_err(|_| Failure::Unavailable("Session work unavailable".into()))?;
    let running_roots = work
        .running
        .iter()
        .filter_map(|id| index.root_id_of(id).cloned())
        .collect::<BTreeSet<_>>();
    let lost_roots = work
        .lost
        .iter()
        .filter_map(|id| index.root_id_of(id).cloned())
        .collect::<BTreeSet<_>>();
    let mut waiting_roots = BTreeSet::new();
    for group in core.locations.loaded_groups() {
        for services in group {
            for request in services.permissions.list() {
                if let Some(root) = index.root_id_of(request.session_id.as_lossless()) {
                    waiting_roots.insert(root.clone());
                }
            }
            for request in services.questions.list() {
                if let Some(root) = index.root_id_of(request.session_id.as_lossless()) {
                    waiting_roots.insert(root.clone());
                }
            }
            for (_, request) in services.guardrails.list_ordered() {
                if let Some(root) = index.root_id_of(request.session_id.as_lossless()) {
                    waiting_roots.insert(root.clone());
                }
            }
        }
    }
    for forms in core.locations.all_form_sets() {
        for form in forms.list(None) {
            if let Some(root) = index.root_id_of(&form.session_id) {
                waiting_roots.insert(root.clone());
            }
        }
    }
    waiting_roots.extend(index.open_review_roots().iter().cloned());
    Ok(Classification {
        running_ids: work.running,
        running_roots,
        waiting_roots,
        lost_roots,
    })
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
        (WorkspaceFilter::Exact { directory, .. }, _, _) => index
            .normalized_directory_active_revision
            .get(directory)
            .copied()
            .unwrap_or(0),
        (_, Some(directory), _) => index
            .directory_active_revision
            .get(directory)
            .copied()
            .unwrap_or(0),
        (_, None, Some(project)) => index
            .project_active_revision
            .get(project)
            .copied()
            .unwrap_or(0),
        (WorkspaceFilter::Any, None, None) => index.active_order_revision,
    };
    let mut material = format!(
        "v2\0{}\0{}\0",
        base64url(&prost::Message::encode_to_vec(&filters)),
        scope_revision
    );
    for id in &classification.waiting_roots {
        if let Some(entry) = index.get(id)
            && filter.matches_base(entry)
        {
            material.push_str("w:");
            material.push_str(&entry.id_text);
            material.push('\0');
        }
    }
    for id in &classification.running_roots {
        if !classification.waiting_roots.contains(id)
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
    let backward = anchor.is_some_and(|anchor| anchor.previous);
    let ascending = (sort == Sort::Ascending) != backward;
    let mut collected = Vec::with_capacity((limit + 1).min(256));
    if ascending {
        let lower = match anchor {
            None => Bound::Unbounded,
            Some(anchor) => Bound::Included((
                anchor.key.updated,
                anchor.key.id.clone(),
                LosslessString::default(),
            )),
        };
        for (updated, id_text, id) in index.by_updated.range((lower, Bound::Unbounded)) {
            if let Some(anchor) = anchor
                && (*updated, id_text.as_str()) <= (anchor.key.updated, anchor.key.id.as_str())
            {
                continue;
            }
            let Some(entry) = index.get(id) else {
                continue;
            };
            if filter.matches(entry, classification) {
                collected.push(Arc::clone(entry));
                if collected.len() > limit {
                    break;
                }
            }
        }
    } else {
        let upper = match anchor {
            None => Bound::Unbounded,
            Some(anchor) => Bound::Excluded((
                anchor.key.updated,
                anchor.key.id.clone(),
                LosslessString::default(),
            )),
        };
        for (_, _, id) in index.by_updated.range((Bound::Unbounded, upper)).rev() {
            let Some(entry) = index.get(id) else {
                continue;
            };
            if filter.matches(entry, classification) {
                collected.push(Arc::clone(entry));
                if collected.len() > limit {
                    break;
                }
            }
        }
    }
    finalize_page(collected, anchor, limit, |entry| classification.key(entry))
}

fn paginate_pinned(
    index: &SessionIndexSnapshot,
    filter: &Filter,
    classification: &Classification,
    anchor: Option<&Anchor>,
    limit: usize,
) -> Page {
    let backward = anchor.is_some_and(|anchor| anchor.previous);
    let mut collected = Vec::with_capacity((limit + 1).min(256));
    let anchor_tuple = anchor.map(|anchor| match anchor.key.pinned {
        Some(pinned) => (
            0u8,
            pinned,
            Reverse(anchor.key.updated),
            Reverse(anchor.key.id.clone()),
            LosslessString::default(),
        ),
        None => (
            1u8,
            0i64,
            Reverse(anchor.key.updated),
            Reverse(anchor.key.id.clone()),
            LosslessString::default(),
        ),
    });
    if !backward {
        let lower = match &anchor_tuple {
            None => Bound::Unbounded,
            Some(key) => Bound::Included(key.clone()),
        };
        for (bucket, pinned, updated, id_text, id) in
            index.by_pinned.range((lower, Bound::Unbounded))
        {
            if let Some(anchor_key) = &anchor_tuple
                && (*bucket, *pinned, *updated, id_text)
                    <= (anchor_key.0, anchor_key.1, anchor_key.2, &anchor_key.3)
            {
                continue;
            }
            let Some(entry) = index.get(id) else {
                continue;
            };
            if filter.matches(entry, classification) {
                collected.push(Arc::clone(entry));
                if collected.len() > limit {
                    break;
                }
            }
        }
    } else {
        let upper = match &anchor_tuple {
            None => Bound::Unbounded,
            Some(key) => Bound::Excluded(key.clone()),
        };
        for (_, _, _, _, id) in index.by_pinned.range((Bound::Unbounded, upper)).rev() {
            let Some(entry) = index.get(id) else {
                continue;
            };
            if filter.matches(entry, classification) {
                collected.push(Arc::clone(entry));
                if collected.len() > limit {
                    break;
                }
            }
        }
    }
    finalize_page(collected, anchor, limit, |entry| classification.key(entry))
}

struct ActiveBuckets {
    waiting: Vec<Arc<SessionEntry>>,
    running: Vec<Arc<SessionEntry>>,
    include_idle_bucket: bool,
}

impl ActiveBuckets {
    fn build(
        index: &SessionIndexSnapshot,
        filter: &Filter,
        classification: &Classification,
    ) -> Self {
        let mut waiting = Vec::new();
        if filter.status.is_none() || filter.status == Some(3) {
            for id in &classification.waiting_roots {
                if let Some(entry) = index.get(id)
                    && entry.info.parent_id.is_none()
                    && filter.matches(entry, classification)
                {
                    waiting.push(Arc::clone(entry));
                }
            }
            waiting.sort_by(|left, right| {
                right
                    .active
                    .cmp(&left.active)
                    .then_with(|| left.id_text.cmp(&right.id_text))
            });
        }
        let mut running = Vec::new();
        if filter.status.is_none() || filter.status == Some(1) {
            for id in &classification.running_roots {
                if !classification.waiting_roots.contains(id)
                    && let Some(entry) = index.get(id)
                    && entry.info.parent_id.is_none()
                    && filter.matches(entry, classification)
                {
                    running.push(Arc::clone(entry));
                }
            }
            running.sort_by(|left, right| {
                right
                    .active
                    .cmp(&left.active)
                    .then_with(|| left.id_text.cmp(&right.id_text))
            });
        }
        let include_idle_bucket = filter.status != Some(3)
            && !(filter.status == Some(1) && filter.parent == ParentFilter::Root);
        Self {
            waiting,
            running,
            include_idle_bucket,
        }
    }

    fn paginate(
        &self,
        index: &SessionIndexSnapshot,
        filter: &Filter,
        classification: &Classification,
        anchor: Option<&Anchor>,
        limit: usize,
    ) -> Page {
        let collected = match anchor {
            None => self.collect_forward(index, filter, classification, None, limit + 1),
            Some(anchor) if anchor.previous => {
                self.collect_backward(index, filter, classification, &anchor.key, limit + 1)
            }
            Some(anchor) => {
                self.collect_forward(index, filter, classification, Some(&anchor.key), limit + 1)
            }
        };
        finalize_page(collected, anchor, limit, |entry| classification.key(entry))
    }

    fn paginate_around(
        &self,
        index: &SessionIndexSnapshot,
        filter: &Filter,
        classification: &Classification,
        around: &session::Id,
        before: usize,
        limit: usize,
    ) -> Page {
        let Some(target) = index
            .get(around.as_lossless())
            .filter(|entry| filter.matches(entry, classification))
        else {
            return self.paginate(index, filter, classification, None, limit);
        };
        let target_key = classification.key(target);
        let mut prefix =
            self.collect_backward(index, filter, classification, &target_key, before + 1);
        let has_previous = prefix.len() > before;
        prefix.truncate(before);
        prefix.reverse();
        let after_limit = limit.saturating_sub(prefix.len() + 1);
        let mut suffix = self.collect_forward(
            index,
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
            .then(|| items.first().map(|entry| classification.key(entry)))
            .flatten();
        let next = has_next
            .then(|| items.last().map(|entry| classification.key(entry)))
            .flatten();
        Page {
            items,
            previous,
            next,
        }
    }

    fn collect_forward(
        &self,
        index: &SessionIndexSnapshot,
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
        if start_bucket == 0 {
            for entry in &self.waiting {
                if after
                    .is_none_or(|key| compare_active_within_bucket(entry, key) == Ordering::Greater)
                {
                    out.push(Arc::clone(entry));
                    if out.len() >= take {
                        return out;
                    }
                }
            }
        }
        if start_bucket <= 1 {
            for entry in &self.running {
                if start_bucket < 1
                    || after.is_none_or(|key| {
                        compare_active_within_bucket(entry, key) == Ordering::Greater
                    })
                {
                    out.push(Arc::clone(entry));
                    if out.len() >= take {
                        return out;
                    }
                }
            }
        }
        if self.include_idle_bucket {
            let lower = match after {
                Some(key) if start_bucket == 2 => Bound::Included((
                    Reverse(key.active),
                    key.id.clone(),
                    LosslessString::default(),
                )),
                _ => Bound::Unbounded,
            };
            for (active, id_text, id) in index.by_active_time.range((lower, Bound::Unbounded)) {
                if start_bucket == 2
                    && let Some(key) = after
                    && (*active, id_text.as_str()) <= (Reverse(key.active), key.id.as_str())
                {
                    continue;
                }
                let Some(entry) = index.get(id) else {
                    continue;
                };
                if entry.info.parent_id.is_none()
                    && (classification.waiting_roots.contains(id)
                        || classification.running_roots.contains(id))
                {
                    continue;
                }
                if filter.matches(entry, classification) {
                    out.push(Arc::clone(entry));
                    if out.len() >= take {
                        return out;
                    }
                }
            }
        }
        out
    }

    fn collect_backward(
        &self,
        index: &SessionIndexSnapshot,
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
        if start_bucket == 2 && self.include_idle_bucket {
            let upper = Bound::Excluded((
                Reverse(before.active),
                before.id.clone(),
                LosslessString::default(),
            ));
            for (_, _, id) in index.by_active_time.range((Bound::Unbounded, upper)).rev() {
                let Some(entry) = index.get(id) else {
                    continue;
                };
                if entry.info.parent_id.is_none()
                    && (classification.waiting_roots.contains(id)
                        || classification.running_roots.contains(id))
                {
                    continue;
                }
                if filter.matches(entry, classification) {
                    out.push(Arc::clone(entry));
                    if out.len() >= take {
                        return out;
                    }
                }
            }
        }
        if start_bucket >= 1 {
            for entry in self.running.iter().rev() {
                if start_bucket > 1 || compare_active_within_bucket(entry, before) == Ordering::Less
                {
                    out.push(Arc::clone(entry));
                    if out.len() >= take {
                        return out;
                    }
                }
            }
        }
        for entry in self.waiting.iter().rev() {
            if start_bucket > 0 || compare_active_within_bucket(entry, before) == Ordering::Less {
                out.push(Arc::clone(entry));
                if out.len() >= take {
                    return out;
                }
            }
        }
        out
    }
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
        .map_err(|_| Failure::Unavailable("Session store unavailable".into()))?;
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

fn unrepresentable() -> Failure {
    Failure::Unavailable("stored Session is not representable on the wire".into())
}
