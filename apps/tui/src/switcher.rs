use crate::style::{Color, ContentStyle};
use crate::{
    actions::{self, Form, Variant, failure, toast},
    chrome::{ACTIVE, BACKGROUND, CHROME, ERROR, INFO, WARNING},
    dialog::{self, PANEL, Panel, SELECTED, SUBDUED, Select, SelectOption, TEXT, View, style},
    session::{App, Modal},
    terminal::{self, Key, Line},
    wire::{self, field},
};
use compio::time::timeout;
use futures_util::FutureExt;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    time::{Duration, Instant},
};
use ycoding_client::{Client, Error, Location, Scope};

const TITLE: &str = "Session library";
const TABS: [&str; 3] = ["Recent", "Archived", "Removed"];
const CHANGE_TIMEOUT: Duration = Duration::from_secs(10);
const SLOT: Color = crate::chrome::SUCCESS;
const HINTS: [(&str, &str); 4] = [
    ("session_pin_toggle", "pin/unpin"),
    ("session_archive", "archive/remove/restore"),
    ("session_delete", "delete"),
    ("session_rename", "rename"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DotThreadSummary {
    pub thread_id: String,
    pub kind: String,
    pub name: Option<String>,
    pub preview: Option<String>,
    pub status: Option<String>,
    pub updated_at: Option<u64>,
}

impl DotThreadSummary {
    pub(crate) fn display_title(&self) -> String {
        if let Some(name) = self
            .name
            .as_deref()
            .filter(|value| !value.trim().is_empty())
        {
            return name.trim().to_owned();
        }
        if self.kind == "root" {
            return "Dot root".into();
        }
        format!("Dot thread {}", short_thread_id(&self.thread_id))
    }

    pub(crate) fn badge(&self) -> &'static str {
        if self.kind == "root" {
            return "Dot · root";
        }
        if self.status.as_deref() == Some("active") {
            return "Dot · active";
        }
        "Dot"
    }

    pub(crate) fn updated_ms(&self) -> Option<u64> {
        self.updated_at.map(|updated_at| {
            if updated_at < 100_000_000_000 {
                updated_at.saturating_mul(1000)
            } else {
                updated_at
            }
        })
    }

    pub(crate) fn relative_updated(&self, now: u64) -> Option<String> {
        self.updated_ms().map(|ms| relative(ms, now))
    }

    pub(crate) fn description(&self, now: u64) -> String {
        let mut parts = vec![self.badge().to_owned()];
        if let Some(when) = self.relative_updated(now) {
            parts.push(when);
        }
        parts.join(" · ")
    }
}

pub(crate) fn short_thread_id(id: &str) -> String {
    let count = id.chars().count();
    if count <= 12 {
        return id.to_owned();
    }
    let prefix: String = id.chars().take(8).collect();
    format!("{prefix}…")
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ActiveClose {
    Pending {
        session: String,
        closed_reason: Option<&'static str>,
    },
    AwaitingClose {
        session: String,
    },
}

#[derive(Default)]
pub(crate) struct State {
    placed: bool,
    deleting: Option<String>,
    confirmation: Option<Confirmation>,
    changes: Changes,
    active_close: Option<ActiveClose>,
    archiving: Option<(String, String, u8)>,
    from_side: bool,
    renaming: Option<String>,
    search: Option<(String, Result<Vec<Value>, String>)>,
    search_serial: u64,
    search_at: Option<Instant>,
    searching: Option<futures_util::future::AbortHandle>,
    tab: u8,
    pub(crate) managing: Option<String>,
    pinned: Vec<Value>,
    roots: Vec<Value>,
    waiting: BTreeSet<String>,
    running: BTreeSet<String>,
    activity_at: Option<u64>,
    defaults: BTreeMap<Place, Result<Defaults, ()>>,
    live_running: BTreeSet<String>,
    activity_changes: Option<BTreeSet<String>>,
    pub dot_threads: Vec<DotThreadSummary>,
    pub dot_threads_loading: bool,
    pub dot_threads_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Op {
    Archive(String),
    RemoveWorkspace(String),
    Unarchive(String),
    Pin(String),
    Unpin(String),
    Delete(String),
    Rename(String, String),
    Search { query: String, serial: u64 },
    Activity,
}

#[derive(Clone, PartialEq, Eq)]
struct Confirmation {
    epoch: String,
    location: Location,
    target: Option<Place>,
    project: Option<String>,
}

impl Confirmation {
    fn for_row(app: &App, row: &Value) -> Self {
        Self {
            epoch: app.epoch.clone(),
            location: app.location.clone(),
            target: session_place(row),
            project: field(row, "projectID").map(str::to_owned),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lifecycle {
    Active,
    Archived,
    Removed,
    Deleted,
}

impl Lifecycle {
    fn pending_label(self) -> &'static str {
        match self {
            Self::Deleted => "Deleting Session…",
            Self::Removed => "Removing Session from workspace…",
            Self::Archived => "Archiving Session…",
            Self::Active => "Restoring Session…",
        }
    }
}

impl Op {
    fn lifecycle(&self) -> Option<(&str, Lifecycle)> {
        match self {
            Self::Archive(id) => Some((id, Lifecycle::Archived)),
            Self::RemoveWorkspace(id) => Some((id, Lifecycle::Removed)),
            Self::Unarchive(id) => Some((id, Lifecycle::Active)),
            Self::Delete(id) => Some((id, Lifecycle::Deleted)),
            _ => None,
        }
    }
}

struct Pending {
    family: BTreeSet<String>,
    op: Op,
    command: String,
    collecting: bool,
    attempts: u8,
    next: Instant,
}

#[derive(Default)]
struct Changes {
    pending: BTreeMap<String, Pending>,
    applied: VecDeque<Applied>,
}

struct Applied {
    id: String,
    lifecycle: Lifecycle,
    sequence: Option<u64>,
}

impl Changes {
    fn prior(&self, id: &str) -> Option<Lifecycle> {
        self.applied
            .iter()
            .find(|row| row.id == id)
            .map(|row| row.lifecycle)
    }

    fn state(&self, row: &Value) -> Lifecycle {
        if let Some(id) = field(row, "id") {
            if let Some(pending) = self.pending.get(id)
                && let Some((_, desired)) = pending.op.lifecycle()
                && desired != Lifecycle::Active
            {
                return desired;
            }
            if let Some(known) = self.prior(id) {
                return known;
            }
        }
        if is_removed(row) {
            Lifecycle::Removed
        } else if row["time"]["archived"].is_number() {
            Lifecycle::Archived
        } else {
            Lifecycle::Active
        }
    }

    fn settle(&mut self, id: &str, change: Lifecycle) {
        if self.prior(id) == Some(Lifecycle::Deleted) {
            return;
        }
        self.pending.remove(id);
        let sequence = self
            .applied
            .iter()
            .position(|row| row.id == id)
            .and_then(|i| self.applied.remove(i))
            .and_then(|row| row.sequence);
        if self.applied.len() >= 512 {
            self.applied.pop_front();
        }
        self.applied.push_back(Applied {
            id: id.to_owned(),
            lifecycle: change,
            sequence,
        });
    }
}

fn submit(app: &mut App, op: Op) -> Next {
    let Some((id, desired)) = op.lifecycle() else {
        return Next::Op(op);
    };
    if !app.online || (matches!(app.modal, Modal::Sessions(_)) && app.session_list_error.is_some())
    {
        app.status("Not sent: reconnect or refresh the Session list", true);
        return Next::None;
    }
    if app
        .switcher
        .changes
        .pending
        .values()
        .any(|item| item.family.contains(id))
        || deleted(app, id)
    {
        return Next::None;
    }
    if app.switcher.changes.pending.len() >= 64 {
        app.status("Not sent: too many Session changes are pending", true);
        return Next::None;
    }
    let Ok(command) = crate::session::new_id("remove") else {
        app.status("Not sent: could not create a Session command ID", true);
        return Next::None;
    };
    let family = if desired == Lifecycle::Deleted {
        deletion_family(app, id)
    } else {
        BTreeSet::from([id.to_owned()])
    };
    if desired == Lifecycle::Deleted {
        hide_project_sessions(app, &family);
    }
    if desired != Lifecycle::Active {
        begin_active_close(app, id);
        if app
            .id
            .as_ref()
            .is_some_and(|active| family.contains(active))
        {
            app.switcher.cancel_search();
            app.modal = Modal::None;
        }
    }
    app.switcher.changes.pending.insert(
        id.to_owned(),
        Pending {
            family,
            op: op.clone(),
            command,
            collecting: true,
            attempts: 0,
            next: Instant::now(),
        },
    );
    app.status(desired.pending_label(), false);
    Next::Op(op)
}

pub(crate) fn delete_member(app: &mut App, session: String) -> Next {
    submit(app, Op::Delete(session))
}

pub(crate) fn manage_active(app: &mut App, op: Op) -> Next {
    if !op.lifecycle().is_some_and(|(id, _)| {
        app.id.as_deref() == Some(id) && field(app.session_info(), "id") == Some(id)
    }) {
        app.status("Session changed; nothing was sent", true);
        return Next::None;
    }
    submit(app, op)
}

pub(crate) fn command(app: &App, op: &Op) -> Option<String> {
    let (id, _) = op.lifecycle()?;
    let pending = app.switcher.changes.pending.get(id)?;
    (pending.op == *op).then(|| pending.command.clone())
}

pub(crate) fn reconcile_at(app: &App) -> Option<Instant> {
    app.switcher
        .changes
        .pending
        .values()
        .filter(|p| !p.collecting && p.attempts < 5)
        .map(|p| p.next)
        .min()
}

pub(crate) fn take_reconcile(app: &mut App, now: Instant) -> Option<(Op, String)> {
    let pending = app
        .switcher
        .changes
        .pending
        .values_mut()
        .find(|p| !p.collecting && p.attempts < 5 && now >= p.next)?;
    pending.collecting = true;
    pending.attempts += 1;
    Some((pending.op.clone(), pending.command.clone()))
}

fn deletion_family(app: &App, id: &str) -> BTreeSet<String> {
    let mut children = BTreeMap::<String, Vec<String>>::new();
    for (child, parent) in app.known_session_parents() {
        children.entry(parent).or_default().push(child);
    }
    let mut waiting = vec![id.to_owned()];
    if let Some(pending) = app.switcher.changes.pending.get(id) {
        waiting.extend(pending.family.iter().cloned());
    }
    let mut family = BTreeSet::new();
    while let Some(member) = waiting.pop() {
        if let Some(more) = children.remove(&member) {
            waiting.extend(more);
        }
        family.insert(member);
    }
    family
}

fn pending_row_label(pending: &Pending) -> &'static str {
    if pending.attempts >= 5 && !pending.collecting {
        "Unconfirmed · reconnect to check"
    } else {
        "Change pending…"
    }
}

pub(crate) fn pending_status(app: &App) -> Option<&'static str> {
    let pending = app
        .switcher
        .changes
        .pending
        .values()
        .max_by_key(|item| (matches!(item.op, Op::Delete(_)), item.next))?;
    if pending.attempts >= 5 && !pending.collecting {
        return Some("Session change unconfirmed · reconnect to check");
    }
    if !pending.collecting || pending.attempts > 0 || !app.online {
        return Some("Session change unconfirmed · checking the runtime");
    }
    Some(pending.op.lifecycle()?.1.pending_label())
}

pub(crate) fn retired(app: &App, id: &str) -> bool {
    matches!(
        app.switcher.changes.prior(id),
        Some(Lifecycle::Removed | Lifecycle::Deleted)
    ) || app.switcher.changes.pending.values().any(|item| {
        matches!(item.op, Op::RemoveWorkspace(_) | Op::Delete(_)) && item.family.contains(id)
    })
}

pub(crate) fn suppressed(app: &App, id: &str) -> bool {
    retired(app, id)
        || app.switcher.changes.prior(id) == Some(Lifecycle::Archived)
        || app
            .switcher
            .changes
            .pending
            .get(id)
            .is_some_and(|item| matches!(item.op, Op::Archive(_)))
}

pub(crate) fn deleted(app: &App, id: &str) -> bool {
    app.switcher.changes.prior(id) == Some(Lifecycle::Deleted)
}

pub(crate) fn deleting(app: &App, id: &str) -> bool {
    app.switcher.changes.deleting(id)
}

impl Changes {
    fn deleting(&self, id: &str) -> bool {
        self.prior(id) == Some(Lifecycle::Deleted)
            || self
                .pending
                .values()
                .any(|pending| matches!(pending.op, Op::Delete(_)) && pending.family.contains(id))
    }
}

fn hide_project_sessions(app: &mut App, family: &BTreeSet<String>) {
    if let Modal::Projects(projects) = &mut app.modal {
        projects.exclude_deleted(|id| family.contains(id));
    }
    if let Some(projects) = &mut app.inline_projects {
        projects.exclude_deleted(|id| family.contains(id));
    }
    if let Some(swarm) = &mut app.rail_swarm {
        if family.contains(&swarm.master) || family.contains(&swarm.owner) {
            app.rail_swarm = None;
        } else if let Some(nodes) = swarm.data.get_mut("nodes").and_then(Value::as_array_mut) {
            nodes.retain(|node| {
                field(node, "sessionID").is_none_or(|id| !family.contains(id))
                    && (node["state"] != "blocked"
                        || field(node, "parentSessionID").is_none_or(|id| !family.contains(id)))
            });
        }
    }
}

pub(crate) fn retired_child(app: &mut App, id: &str) {
    apply_lifecycle(
        app,
        id,
        Lifecycle::Deleted,
        Some(BTreeSet::from([id.to_owned()])),
    );
}

fn commit(app: &mut App, id: &str, change: Lifecycle) {
    apply_lifecycle(app, id, change, None);
}

fn apply_lifecycle(app: &mut App, id: &str, change: Lifecycle, exact: Option<BTreeSet<String>>) {
    if deleted(app, id) {
        return;
    }
    if change == Lifecycle::Deleted {
        let single = exact.is_some();
        let family = exact.unwrap_or_else(|| deletion_family(app, id));
        hide_project_sessions(app, &family);
        let remove = |rows: &mut Vec<Value>| {
            rows.retain(|row| {
                field(row, "id").is_none_or(|key| !family.contains(key))
                    && (single
                        || field(row, "parentID").is_none_or(|parent| !family.contains(parent)))
            })
        };
        remove(&mut app.list);
        remove(&mut app.switcher.pinned);
        remove(&mut app.switcher.roots);
        if let Some((_, Ok(rows))) = &mut app.switcher.search {
            remove(rows);
        }
        for key in &family {
            if key != id {
                app.switcher.changes.settle(key, change);
            }
            app.switcher.waiting.remove(key);
            app.switcher.running.remove(key);
            app.switcher.live_running.remove(key);
            app.forget_deleted(key);
        }
        if app
            .switcher
            .deleting
            .as_ref()
            .is_some_and(|key| family.contains(key))
        {
            app.switcher.deleting = None;
            app.switcher.confirmation = None;
        }
        if app
            .switcher
            .archiving
            .as_ref()
            .is_some_and(|(key, ..)| family.contains(key))
        {
            app.switcher.archiving = None;
            app.switcher.confirmation = None;
        }
    }
    app.switcher.changes.settle(id, change);
    if change == Lifecycle::Active {
        for row in app
            .list
            .iter_mut()
            .chain(&mut app.switcher.pinned)
            .chain(&mut app.switcher.roots)
            .chain(
                app.switcher
                    .search
                    .iter_mut()
                    .filter_map(|(_, result)| result.as_mut().ok())
                    .flatten(),
            )
        {
            if field(row, "id") == Some(id)
                && let Some(time) = row["time"].as_object_mut()
            {
                time.remove("archived");
                time.remove("removed");
            }
        }
        if active_close_matches(app, id) {
            clear_active_close(app);
        }
    }
}

pub(crate) enum Outcome {
    Settled(Op, String, Result<(), String>),
    Unconfirmed(Op, String),
    Changed(Op, Result<(), String>),
    Searched {
        query: String,
        serial: u64,
        result: Result<Vec<Value>, String>,
    },
    Activity(Activity),
}

#[derive(Default)]
pub(crate) struct Activity {
    pub pinned: Option<Vec<Value>>,
    pub roots: Vec<Value>,
    pub waiting: Option<BTreeSet<String>>,
    pub running: Option<BTreeSet<String>>,
    pub dot_threads: Option<Vec<DotThreadSummary>>,
    pub defaults: BTreeMap<Place, Result<Defaults, ()>>,
}

pub(crate) type Place = (String, Option<String>);

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Defaults {
    pub model: Option<Value>,
    pub agents: Vec<Value>,
}

pub(crate) enum Next {
    None,
    Submit(usize),
    Op(Op),
    New,
    Manage(String),
}

pub(crate) fn open(app: &mut App) {
    app.switcher.cancel_search();
    app.modal = Modal::Sessions(Select::default());
    let dot_threads = std::mem::take(&mut app.switcher.dot_threads);
    let dot_threads_loading = app.switcher.dot_threads_loading;
    let dot_threads_error = app.switcher.dot_threads_error.take();
    let live_running = if app.online {
        std::mem::take(&mut app.switcher.live_running)
    } else {
        BTreeSet::new()
    };
    let mut running = live_running.clone();
    if app.online
        && app.transcript.running
        && let Some(id) = &app.id
    {
        running.insert(id.clone());
    }
    app.switcher = State {
        search_serial: app.switcher.search_serial,
        changes: std::mem::take(&mut app.switcher.changes),
        active_close: app.switcher.active_close.take(),
        running,
        live_running,
        dot_threads,
        dot_threads_loading,
        dot_threads_error,
        ..State::default()
    };
    focus(app);
}

pub(crate) fn open_archive(app: &mut App) {
    open(app);
    app.switcher.tab = 1;
    if let Modal::Sessions(select) = &mut app.modal {
        select.selected = 0;
        select.offset = 0;
    }
}

pub(crate) fn heading(app: &App) -> &'static str {
    match app.switcher.tab {
        1 => "Archived sessions",
        2 => "Removed sessions",
        _ if app.choosing_session() && !app.choosing_primary() => "Choose a Session",
        _ => TITLE,
    }
}

pub(crate) fn browsing_retired(app: &App) -> bool {
    matches!(app.modal, Modal::Sessions(_)) && app.switcher.tab != 0
}

pub(crate) fn disconnected(app: &mut App) {
    if let Modal::Projects(projects) = &mut app.modal {
        projects.confirm = None;
    }
    if let Some(projects) = &mut app.inline_projects {
        projects.confirm = None;
    }
    app.switcher.cancel_search();
    app.switcher.activity_changes = None;
    app.switcher.deleting = None;
    app.switcher.confirmation = None;
    app.switcher.archiving = None;
    app.switcher.managing = None;
    app.switcher.from_side = false;
    for pending in app.switcher.changes.pending.values_mut() {
        pending.collecting = false;
        pending.attempts = 0;
        pending.next = Instant::now();
    }
    app.switcher.live_running.clear();
    app.switcher.running.clear();
    app.switcher.waiting.clear();
}

pub(crate) fn known_roots(app: &App) -> Vec<Value> {
    let mut roots = Vec::new();
    let mut seen = BTreeSet::new();
    for session in app
        .list
        .iter()
        .chain(&app.switcher.pinned)
        .chain(&app.switcher.roots)
    {
        if app.switcher.changes.state(session) == Lifecycle::Active
            && session["parentID"].is_null()
            && field(session, "id").is_some_and(|id| seen.insert(id))
        {
            roots.push(session.clone());
        }
    }
    roots
}

pub(crate) fn quick_slots(app: &App) -> Vec<String> {
    let mut roots = known_roots(app);
    roots.retain(|session| field(session, "id").is_some_and(|id| !suppressed(app, id)));
    crate::navigate::slots(&roots)
}

pub(crate) fn observe(app: &mut App, event: &Value) -> bool {
    let kind = field(event, "type").unwrap_or_default();
    let data = &event["data"];
    let root_id = field(data, "rootSessionID");
    let session_id = field(data, "sessionID");
    let target = root_id.or(session_id);
    let is_child = root_id.is_some() && session_id.is_some() && root_id != session_id;
    if field(event, "sourceEpoch").is_some_and(|epoch| epoch != app.epoch) {
        return false;
    }
    if let Some(id) = session_id {
        if kind != "session.deleted" && deleting(app, id) {
            return false;
        }
        let changes = &app.switcher.changes;
        let change = match kind {
            "session.unarchived" => Some(Lifecycle::Active),
            "session.deleted" => Some(Lifecycle::Deleted),
            "session.archived" if data["removed"] == true => Some(Lifecycle::Removed),
            "session.archived"
                if changes.prior(id) != Some(Lifecycle::Removed)
                    && changes
                        .pending
                        .get(id)
                        .is_none_or(|pending| matches!(pending.op, Op::Archive(_))) =>
            {
                Some(Lifecycle::Archived)
            }
            _ => None,
        };
        if let Some(change) = change {
            let durable = &event["durable"];
            if field(durable, "aggregateID").is_some_and(|owner| owner != id) {
                return false;
            }
            let seq = durable["seq"].as_u64();
            if let Some(applied) = changes.applied.iter().find(|row| row.id == id)
                && let Some(previous) = applied.sequence
                && seq.is_none_or(|n| {
                    n < previous
                        || (n == previous
                            && !(change == Lifecycle::Removed
                                && applied.lifecycle == Lifecycle::Archived))
                })
            {
                return false;
            }
            let pending = changes.pending.contains_key(id);
            commit(app, id, change);
            if let Some(value) = seq
                && let Some(applied) = app
                    .switcher
                    .changes
                    .applied
                    .back_mut()
                    .filter(|row| row.id == id)
            {
                applied.sequence = Some(value);
            }
            if pending && change != Lifecycle::Active {
                ack_active_close(app, id);
            }
        }
    }
    enum Change {
        Started,
        Stopped,
        Refresh,
    }
    let change = match kind {
        "session.execution.started" => Some(Change::Started),
        "session.status" => match field(&data["status"], "type") {
            Some("busy" | "retry") => Some(Change::Started),
            Some("idle") => Some(Change::Stopped),
            _ => None,
        },
        "session.execution.succeeded"
        | "session.execution.failed"
        | "session.execution.interrupted"
        | "session.work.completed"
        | "session.deleted"
        | "session.idle" => Some(Change::Stopped),
        "session.created"
        | "session.updated"
        | "session.renamed"
        | "session.archived"
        | "session.unarchived"
        | "session.pinned"
        | "session.unpinned"
        | "permission.asked"
        | "permission.replied"
        | "permission.rejected"
        | "permission.cancelled"
        | "permission.deferred"
        | "question.asked"
        | "question.replied"
        | "question.rejected"
        | "question.timed_out"
        | "question.deferred"
        | "guardrail.asked"
        | "guardrail.replied"
        | "guardrail.cancelled"
        | "guardrail.decided"
        | "guardrail.deferred"
        | "session.review.deferred"
        | "session.review.decided"
        | "session.review.withdrawn"
        | "session.review.consumed"
        | "form.created"
        | "form.replied"
        | "form.cancelled"
        | "form.timed_out"
        | "form.deferred" => Some(Change::Refresh),
        _ => None,
    };
    let Some(change) = change else {
        return false;
    };
    if app.online {
        match (&change, target) {
            (Change::Started, Some(id)) => {
                app.switcher.live_running.insert(id.to_owned());
            }
            (Change::Stopped, Some(id)) if !is_child => {
                app.switcher.live_running.remove(id);
            }
            _ => {}
        }
    }
    if !matches!(app.modal, Modal::Sessions(_)) {
        return false;
    }
    if !matches!(change, Change::Refresh)
        && let Some(id) = target
        && let Some(changes) = &mut app.switcher.activity_changes
    {
        changes.insert(id.to_owned());
    }
    if app.online {
        match (change, target) {
            (Change::Started, Some(id)) => {
                app.switcher.running.insert(id.to_owned());
            }
            (Change::Stopped, Some(id)) if !is_child => {
                app.switcher.running.remove(id);
            }
            _ => {}
        }
    }
    true
}

pub(crate) fn reload(app: &mut App, items: Vec<Value>) {
    let kept = selected(app);
    for item in &items {
        if is_removed(item)
            && let Some(id) = field(item, "id")
            && let Some(row) = app
                .switcher
                .changes
                .applied
                .iter_mut()
                .find(|row| row.id == id)
            && row.lifecycle == Lifecycle::Archived
        {
            row.lifecycle = Lifecycle::Removed;
        }
    }
    app.list = items
        .into_iter()
        .filter(|row| {
            field(row, "id").is_none_or(|id| !deleted(app, id))
                && field(row, "parentID").is_none_or(|id| !deleted(app, id))
        })
        .collect();
    if let Some(id) = kept {
        place(app, |option| option == id.as_str());
        return;
    }
    focus(app);
}

fn focus(app: &mut App) {
    if app.switcher.placed || app.list.is_empty() {
        return;
    }
    app.switcher.placed = true;
    let current = app.id.clone();
    place(app, |id| Some(id) == current.as_deref());
}

fn place(app: &mut App, wanted: impl Fn(&str) -> bool) {
    let Modal::Sessions(select) = &app.modal else {
        return;
    };
    let at = sessions(app, &select.filter.text())
        .iter()
        .position(|(session, _)| field(session, "id").is_some_and(&wanted))
        .unwrap_or_default();
    if let Modal::Sessions(select) = &mut app.modal {
        select.selected = at;
        select.offset = 0;
    }
}

fn selected(app: &App) -> Option<String> {
    let Modal::Sessions(select) = &app.modal else {
        return None;
    };
    if !app.switcher.placed {
        return None;
    }
    chosen(app, &select.filter.text(), select.selected)
}

pub(crate) fn options(app: &App, filter: &str, now: u64) -> Vec<SelectOption> {
    sessions(app, filter)
        .into_iter()
        .map(|(session, category)| {
            let updated = session["time"]["updated"]
                .as_u64()
                .map(|at| relative(at, now))
                .unwrap_or_default();
            let id = field(session, "id");
            let deleting = id.is_some() && app.switcher.deleting.as_deref() == id;
            let pending = id.and_then(|id| app.switcher.changes.pending.get(id));
            SelectOption {
                title: if let Some(pending) = pending {
                    pending_row_label(pending).to_owned()
                } else if deleting {
                    format!("Press {} again to confirm", shortcut(app, "session_delete"))
                } else {
                    title(session).to_owned()
                },
                description: Some(session_description(session, &updated)),
                category: category.into(),
                keywords: String::new(),
                footer: field(&session["location"], "directory")
                    .filter(|directory| *directory != app.location.directory)
                    .map(|directory| {
                        let name = std::path::Path::new(directory)
                            .file_name()
                            .map_or_else(|| directory.into(), |name| name.to_string_lossy());
                        dialog::truncate(&name, 20)
                    })
                    .unwrap_or_default(),
                current: app.dot_thread.is_none() && id == app.id.as_deref(),
            }
        })
        .collect()
}

pub(crate) fn chosen(app: &App, filter: &str, index: usize) -> Option<String> {
    sessions(app, filter)
        .get(index)
        .and_then(|(session, _)| field(session, "id"))
        .map(str::to_owned)
}

pub(crate) fn parse_dot_threads(value: &Value) -> Vec<DotThreadSummary> {
    let root_id = field(&value["data"], "rootThreadID");
    let Some(items) = value["data"]["threads"].as_array() else {
        return Vec::new();
    };
    let mut seen = BTreeSet::new();
    let mut threads = Vec::new();
    for item in items {
        let Some(thread_id) = field(item, "threadID") else {
            continue;
        };
        if !seen.insert(thread_id.to_owned()) {
            continue;
        }
        let kind = field(item, "kind")
            .unwrap_or(if root_id == Some(thread_id) {
                "root"
            } else {
                "task"
            })
            .to_owned();
        let name = field(item, "name")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let preview = field(item, "preview")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let status = field(item, "status").map(str::to_owned);
        let updated_at = item["updatedAt"].as_u64();
        threads.push(DotThreadSummary {
            thread_id: thread_id.to_owned(),
            kind,
            name,
            preview,
            status,
            updated_at,
        });
    }
    threads
}

pub(crate) fn sessions<'a>(app: &'a App, filter: &str) -> Vec<(&'a Value, &'static str)> {
    grouped(app, filter, app.switcher.tab)
}

pub(crate) fn side_sessions(app: &App) -> Vec<(&Value, &'static str)> {
    grouped(app, "", 0)
}

pub(crate) fn remove_from_side(app: &mut App, id: String) {
    if !app.online || app.session_list_error.is_some() {
        app.status("Not sent: the Session list is unavailable", true);
        return;
    }
    let Some((name, confirmation)) = side_sessions(app)
        .into_iter()
        .find(|(s, _)| field(s, "id") == Some(id.as_str()))
        .map(|(s, _)| (terminal::safe(title(s)), Confirmation::for_row(app, s)))
    else {
        app.status("Session list changed; nothing was removed", true);
        return;
    };
    app.switcher.confirmation = Some(confirmation);
    app.modal = Modal::Sessions(Select::default());
    app.switcher.from_side = true;
    app.switcher.archiving = Some((id, name, 2));
}

fn grouped<'a>(app: &'a App, filter: &str, tab: u8) -> Vec<(&'a Value, &'static str)> {
    let query = filter.trim().to_lowercase();
    let matches = |session: &Value| title(session).to_lowercase().contains(&query);
    let searched = app
        .switcher
        .search
        .as_ref()
        .filter(|(text, _)| !filter.is_empty() && text == filter)
        .and_then(|(_, result)| result.as_ref().ok());
    let mut known = Vec::<&Value>::new();
    let mut distinct = BTreeSet::new();
    for session in app
        .list
        .iter()
        .chain(searched.into_iter().flatten())
        .chain(&app.switcher.pinned)
        .chain(&app.switcher.roots)
    {
        if field(session, "id").is_some()
            && session["parentID"].is_null()
            && session["origin"] != "dots-unattributed"
            && field(session, "id").is_some_and(|id| distinct.insert(id))
        {
            known.push(session);
        }
    }
    let mut pinned = known
        .iter()
        .copied()
        .filter(|session| {
            session["time"]["pinned"].is_number()
                && app.switcher.changes.state(session) == Lifecycle::Active
        })
        .collect::<Vec<_>>();
    pinned.sort_by(|a, b| {
        let at = |session: &Value| session["time"]["pinned"].as_f64().unwrap_or_default();
        at(a)
            .total_cmp(&at(b))
            .then_with(|| field(a, "id").cmp(&field(b, "id")))
    });
    let mut active = known
        .iter()
        .copied()
        .filter(|session| {
            !session["time"]["pinned"].is_number()
                && app.switcher.changes.state(session) == Lifecycle::Active
        })
        .collect::<Vec<_>>();
    active.sort_by_key(|session| std::cmp::Reverse(session["time"]["updated"].as_u64()));
    let waiting = active
        .iter()
        .copied()
        .filter(|session| waiting(app, session))
        .collect::<Vec<_>>();
    let running = active
        .iter()
        .copied()
        .filter(|session| running(app, session))
        .collect::<Vec<_>>();
    let pool = searched.map_or_else(
        || app.list.iter().filter(|session| matches(session)).collect(),
        |found| found.iter().collect::<Vec<_>>(),
    );
    let recent = pool
        .iter()
        .copied()
        .filter(|session| app.switcher.changes.state(session) == Lifecycle::Active)
        .collect::<Vec<_>>();
    let archived = pool
        .iter()
        .copied()
        .filter(|session| app.switcher.changes.state(session) == Lifecycle::Archived)
        .collect::<Vec<_>>();
    let removed = pool
        .iter()
        .copied()
        .filter(|session| app.switcher.changes.state(session) == Lifecycle::Removed)
        .collect::<Vec<_>>();
    let mut shown = BTreeSet::new();
    [
        (pinned, "Pinned", true),
        (waiting, "Waiting for action", true),
        (running, "Running", true),
        (recent, "Recent", false),
        (archived, "Archived", false),
        (removed, "Removed", false),
    ]
    .into_iter()
    .flat_map(|(list, category, filtered)| {
        list.into_iter()
            .filter(move |session| !filtered || matches(session))
            .map(move |session| (session, category))
    })
    .filter(|(session, _)| {
        field(session, "id").is_some_and(|id| shown.insert(id.to_owned()))
            && session["parentID"].is_null()
            && session["origin"] != "dots-unattributed"
    })
    .filter(|(_, category)| {
        !filter.is_empty()
            || match tab {
                0 => !matches!(*category, "Archived" | "Removed"),
                1 => *category == "Archived",
                _ => *category == "Removed",
            }
    })
    .collect()
}

fn waiting(app: &App, session: &Value) -> bool {
    session["time"]["archived"].is_null()
        && field(session, "id").is_some_and(|id| app.switcher.waiting.contains(id))
}

pub(crate) struct Workload {
    pub(crate) read_at: u64,
    pub(crate) running: Vec<(String, String)>,
    pub(crate) waiting: usize,
}

pub(crate) fn workload(app: &App) -> Option<Workload> {
    let read_at = app.switcher.activity_at?;
    let known = |id: &str| {
        app.switcher
            .roots
            .iter()
            .chain(&app.list)
            .chain(&app.switcher.pinned)
            .find(|session| field(session, "id") == Some(id))
    };
    Some(Workload {
        read_at,
        running: app
            .switcher
            .running
            .iter()
            .filter(|id| !suppressed(app, id))
            .map(|id| match known(id) {
                Some(session) => (
                    crate::terminal::safe(title(session)),
                    model_in_use(app, session),
                ),
                None => (crate::terminal::safe(id), "loading model".to_owned()),
            })
            .collect(),
        waiting: app
            .switcher
            .waiting
            .iter()
            .filter(|id| !suppressed(app, id))
            .count(),
    })
}

fn route_label(model: &Value) -> Option<String> {
    let id = field(model, "id")?;
    let mut route = crate::chrome::model_id_label(field(model, "providerID")?, id);
    for key in ["variant", "profile"] {
        if let Some(value) = field(model, key) {
            route.push_str(" · ");
            route.push_str(value);
        }
    }
    Some(crate::terminal::safe(&route))
}

fn session_place(session: &Value) -> Option<Place> {
    let location = &session["location"];
    Some((
        field(location, "directory")?.to_owned(),
        field(location, "workspaceID").map(str::to_owned),
    ))
}

fn model_in_use(app: &App, session: &Value) -> String {
    if let Some(route) = route_label(&session["model"]) {
        return route;
    }
    let defaults = match session_place(session).and_then(|place| app.switcher.defaults.get(&place))
    {
        None => return "loading default model".to_owned(),
        Some(Err(())) => return "default model failed to load".to_owned(),
        Some(Ok(defaults)) => defaults,
    };
    let agent = match field(session, "agent") {
        Some(id) => defaults
            .agents
            .iter()
            .find(|agent| field(agent, "id") == Some(id)),
        None => defaults.agents.iter().find(|agent| {
            agent["mode"] != "subagent"
                && agent["hidden"] != true
                && field(agent, "id") != Some("btw")
        }),
    };
    agent
        .and_then(|agent| route_label(&agent["model"]))
        .or_else(|| defaults.model.as_ref().and_then(route_label))
        .map_or_else(
            || "no default model set".to_owned(),
            |route| format!("{route} · default"),
        )
}

async fn defaults_at(client: &Client, (directory, workspace_id): Place) -> Result<Defaults, ()> {
    let location = Location {
        directory,
        workspace_id,
    };
    let read = |operation: &'static str| {
        wire::read(
            client,
            operation,
            Scope::Location(location.clone()),
            json!({"query":{}}),
        )
    };
    let (model, agents) = futures_util::join!(read("model.default"), read("agent.list"));
    let mut model = model.map_err(|_| ())?;
    let mut agents = agents.map_err(|_| ())?;
    Ok(Defaults {
        model: Some(model["data"]["selection"].take()).filter(Value::is_object),
        agents: std::mem::take(agents["data"].as_array_mut().ok_or(())?),
    })
}

pub(crate) fn live_running(app: &App, session: &str) -> bool {
    app.switcher.live_running.contains(session)
}

pub(crate) fn moving(app: &App) -> bool {
    !app.switcher.running.is_empty()
}

fn running(app: &App, session: &Value) -> bool {
    session["time"]["archived"].is_null()
        && field(session, "id").is_some_and(|id| app.switcher.running.contains(id))
}

pub(crate) fn view(options: &[SelectOption]) -> View {
    View::new(options, "")
}

pub(crate) fn key(app: &mut App, key: Key, size: (usize, usize)) -> Next {
    let (_, _, width, height) = dialog::page_geometry(size);
    if (width < 28 || height < 8) && key != Key::Escape {
        app.status("Enlarge the terminal to manage Sessions", true);
        return Next::None;
    }
    if app.switcher.archiving.is_some() {
        return confirm(app, key);
    }
    let Modal::Sessions(select) = &app.modal else {
        return Next::None;
    };
    let filter = select.filter.text().clone();
    let target = sessions(app, &filter)
        .get(select.selected)
        .map(|(session, _)| (*session).clone());
    match key {
        Key::Tab | Key::BackTab if filter.is_empty() => {
            let step = if key == Key::Tab { 1 } else { TABS.len() - 1 };
            app.switcher.tab = ((usize::from(app.switcher.tab) + step) % TABS.len()) as u8;
            app.switcher.deleting = None;
            if let Modal::Sessions(select) = &mut app.modal {
                select.selected = 0;
                select.offset = 0;
            }
            return Next::None;
        }
        Key::Ctrl('t') => {
            app.modal = Modal::None;
            return Next::New;
        }
        Key::Ctrl('o') => {
            if let Some(id) = target.as_ref().and_then(|session| field(session, "id")) {
                return Next::Manage(id.to_owned());
            }
        }
        _ => {}
    }
    let deleting = app.switcher.deleting.take();
    let id = target
        .as_ref()
        .and_then(|session| field(session, "id"))
        .map(str::to_owned);
    let action = app.keymap.commands(false, &key).into_iter().find(|name| {
        matches!(
            *name,
            "session_archive" | "session_pin_toggle" | "session_delete" | "session_rename"
        )
    });
    match (action, target, id) {
        (Some("session_archive" | "session_delete"), _, Some(id))
            if app.switcher.changes.pending.contains_key(&id) =>
        {
            Next::None
        }
        (None, _, _) if key == Key::Escape && deleting.is_some() => {
            app.switcher.confirmation = None;
            Next::None
        }
        (Some("session_delete"), Some(session), Some(id)) => {
            let scope = Confirmation::for_row(app, &session);
            if let Some(original) = deleting {
                if original != id || app.switcher.confirmation.take() != Some(scope) {
                    app.status("Session changed; nothing was deleted", true);
                    return Next::None;
                }
                return submit(app, Op::Delete(id));
            }
            app.switcher.confirmation = Some(scope);
            app.switcher.deleting = Some(id);
            Next::None
        }
        (Some("session_archive"), Some(session), Some(id)) => {
            if matches!(
                app.switcher.changes.state(&session),
                Lifecycle::Archived | Lifecycle::Removed
            ) {
                return submit(app, Op::Unarchive(id));
            }
            app.switcher.confirmation = Some(Confirmation::for_row(app, &session));
            app.switcher.archiving = Some((id, title(&session).to_owned(), 1));
            Next::None
        }
        (Some("session_pin_toggle"), Some(session), Some(id)) => {
            Next::Op(if session["time"]["pinned"].is_number() {
                Op::Unpin(id)
            } else {
                Op::Pin(id)
            })
        }
        (Some("session_rename"), Some(session), Some(id)) => {
            app.modal = Modal::None;
            actions::open(app, Form::Rename, title(&session));
            app.switcher.renaming = Some(id);
            Next::None
        }
        (Some(_), ..) => Next::None,
        (None, ..) => {
            let options = options(app, &filter, crate::session::epoch_millis());
            let view = view(&options);
            let viewport = Library::new(size, options.len(), select.selected).visible;
            let Modal::Sessions(select) = &mut app.modal else {
                return Next::None;
            };
            match select.bound_key(key, &app.keymap, &view, viewport) {
                dialog::Outcome::Close => {
                    app.switcher.cancel_search();
                    app.modal = Modal::None;
                    Next::None
                }
                dialog::Outcome::Submit(index) => Next::Submit(index),
                dialog::Outcome::None if select.filter.text() != filter => {
                    app.switcher.cancel_search();
                    app.switcher.search = None;
                    app.switcher.search_serial = app.switcher.search_serial.wrapping_add(1);
                    if !select.filter.text().is_empty() {
                        app.switcher.search_at = Some(Instant::now() + Duration::from_millis(120));
                    }
                    Next::None
                }
                dialog::Outcome::None => Next::None,
            }
        }
    }
}

pub(crate) fn confirming(app: &App) -> bool {
    matches!(app.modal, Modal::Sessions(_))
        && (app.switcher.archiving.is_some() || app.switcher.deleting.is_some())
}

pub(crate) fn cancel_confirmation(app: &mut App) -> bool {
    if !matches!(app.modal, Modal::Sessions(_)) || app.switcher.archiving.is_none() {
        return false;
    }
    confirm(app, Key::Escape);
    true
}

fn confirm(app: &mut App, key: Key) -> Next {
    let Some((_, _, choice)) = app.switcher.archiving.as_mut() else {
        return Next::None;
    };
    match key {
        Key::Left | Key::Up | Key::BackTab => *choice = choice.saturating_sub(1),
        Key::Right | Key::Down | Key::Tab => *choice = (*choice + 1).min(2),
        Key::Escape | Key::Enter => {
            let Some((id, _, choice)) = app.switcher.archiving.take() else {
                return Next::None;
            };
            let prior = app.switcher.confirmation.take();
            let side = std::mem::take(&mut app.switcher.from_side);
            let filter = match &app.modal {
                Modal::Sessions(select) if !side => select.filter.text(),
                _ => String::new(),
            };
            if side {
                app.modal = Modal::None;
            }
            if key == Key::Escape || choice == 0 {
                return Next::None;
            }
            let candidates = if side {
                side_sessions(app)
            } else {
                sessions(app, &filter)
            };
            if !candidates.into_iter().any(|(row, _)| {
                field(row, "id") == Some(id.as_str())
                    && app.switcher.changes.state(row) == Lifecycle::Active
                    && prior.as_ref() == Some(&Confirmation::for_row(app, row))
            }) {
                app.status("Session list changed; nothing was removed", true);
                return Next::None;
            }
            return submit(
                app,
                if choice == 1 {
                    Op::Archive(id)
                } else {
                    Op::RemoveWorkspace(id)
                },
            );
        }
        _ => {}
    }
    Next::None
}

pub(crate) fn click(
    app: &mut App,
    size: (usize, usize),
    (row, col): (usize, usize),
) -> Option<Key> {
    if let Some((_, title, choice)) = &app.switcher.archiving {
        let panel = archive_panel(title, *choice, size);
        if !(panel.x..panel.x + panel.width).contains(&col) {
            return None;
        }
        let picked = row
            .checked_sub(panel.y + panel.lines.len().checked_sub(3)?)
            .filter(|at| *at < 3)?;
        if let Some((_, _, choice)) = app.switcher.archiving.as_mut() {
            *choice = picked as u8;
        }
        return Some(Key::Enter);
    }
    let Modal::Sessions(select) = &app.modal else {
        return None;
    };
    let filter = select.filter.text();
    let list = sessions(app, &filter);
    let layout = Library::new(size, list.len(), select.selected);
    let x = col.checked_sub(layout.x)?;
    let y = row.checked_sub(layout.y)?;
    if x >= layout.width || y >= layout.height {
        return None;
    }
    if y == layout.height.saturating_sub(2) && layout.height > 7 {
        if x < 31 && filter.is_empty() {
            let mut start = 0;
            for (index, tab) in TABS.iter().enumerate() {
                if (start..start + tab.len() + 1).contains(&x) {
                    let current = usize::from(app.switcher.tab);
                    return (current != index).then_some(if (current + 1) % TABS.len() == index {
                        Key::Tab
                    } else {
                        Key::BackTab
                    });
                }
                start += tab.len() + 3;
            }
        }
        return (layout.width >= 47 && (32..47).contains(&x)).then_some(Key::Ctrl('t'));
    }
    if layout.height > 7
        && (y + 1 == layout.height || y == layout.hint_row())
        && list.get(select.selected).is_some()
        && pending_status(app).is_none()
    {
        if y + 1 == layout.height {
            if x < 13 {
                return Some(Key::Ctrl('o'));
            }
            if (15..25).contains(&x) {
                return Some(Key::Enter);
            }
        }
        if y != layout.hint_row() {
            return None;
        }
        return hint_actions(app, layout.width)
            .into_iter()
            .find(|(at, label, _)| (*at..*at + terminal::cell_width(label)).contains(&x))
            .and_then(|(_, _, key)| key);
    }
    let index = layout.hit(row, col, list.len())?;
    if let Modal::Sessions(select) = &mut app.modal {
        select.selected = index;
    }
    Some(Key::Enter)
}

impl State {
    pub(crate) fn exclude_deleted_nodes(&self, board: &mut Value) {
        if self.changes.pending.is_empty() && self.changes.applied.is_empty() {
            return;
        }
        let Some(nodes) = board.get_mut("nodes").and_then(Value::as_array_mut) else {
            return;
        };
        let mut suppressed = BTreeSet::new();
        let mut children = BTreeMap::<&str, Vec<&str>>::new();
        for node in nodes.iter() {
            let Some(id) = field(node, "sessionID") else {
                continue;
            };
            if self.changes.deleting(id) {
                suppressed.insert(id);
            }
            if (node["role"] == "subagent" || node["state"] == "blocked")
                && let Some(parent) = field(node, "parentSessionID")
            {
                children.entry(parent).or_default().push(id);
                if self.changes.deleting(parent) {
                    suppressed.insert(parent);
                }
            }
        }
        if suppressed.is_empty() {
            return;
        }
        let mut pending = suppressed.iter().copied().collect::<Vec<_>>();
        while let Some(id) = pending.pop() {
            if let Some(next) = children.remove(id) {
                pending.extend(next.into_iter().filter(|child| suppressed.insert(child)));
            }
        }
        let suppressed = suppressed
            .into_iter()
            .map(str::to_owned)
            .collect::<BTreeSet<_>>();
        nodes.retain(|node| field(node, "sessionID").is_none_or(|id| !suppressed.contains(id)));
    }

    fn cancel_search(&mut self) {
        self.search_at = None;
        if let Some(read) = self.searching.take() {
            read.abort();
        }
    }

    pub(crate) fn reading_search(&mut self, read: futures_util::future::AbortHandle) {
        self.searching = Some(read);
    }
}

pub(crate) fn search_at(app: &App) -> Option<Instant> {
    if matches!(app.modal, Modal::Sessions(_)) {
        app.switcher.search_at
    } else {
        None
    }
}

pub(crate) fn take_search(app: &mut App, now: Instant) -> Option<Op> {
    let Modal::Sessions(select) = &app.modal else {
        app.switcher.cancel_search();
        return None;
    };
    if now < app.switcher.search_at? {
        return None;
    }
    app.switcher.search_at = None;
    let query = select.filter.text();
    (!query.is_empty()).then_some(Op::Search {
        query,
        serial: app.switcher.search_serial,
    })
}

pub(crate) fn follow(app: &mut App) -> Vec<Op> {
    let mut ops = vec![Op::Activity];
    if let Modal::Sessions(select) = &app.modal
        && app.switcher.search_at.is_none()
        && app.switcher.searching.is_none()
        && !select.filter.text().is_empty()
    {
        app.switcher.search_serial = app.switcher.search_serial.wrapping_add(1);
        ops.push(Op::Search {
            query: select.filter.text(),
            serial: app.switcher.search_serial,
        });
    }
    ops
}

pub(crate) fn renamed(app: &mut App, next: &crate::actions::Next) -> Option<Op> {
    if app.actions.prompt.is_none() {
        app.switcher.renaming = None;
        return None;
    }
    let crate::actions::Next::Act(crate::actions::Op::Rename(title)) = next else {
        return None;
    };
    let id = app.switcher.renaming.clone()?;
    Some(Op::Rename(id, title.clone()))
}

pub(crate) async fn perform(
    client: &Client,
    location: &Location,
    op: Op,
    known: Vec<Value>,
) -> Outcome {
    if op.lifecycle().is_some() {
        return match crate::session::new_id("remove") {
            Ok(command) => match perform_change(client, op, command, false).await {
                Outcome::Settled(op, _, result) => Outcome::Changed(op, result),
                other => other,
            },
            Err(error) => Outcome::Changed(op, Err(error.to_string())),
        };
    }
    let change = |operation: &'static str, id: &str, payload: Option<Value>| {
        let mut request = json!({"params":{"sessionID":id}});
        if let Some(payload) = payload {
            request["payload"] = payload;
        }
        let call = client.call(operation, Scope::Session(id.into()), wire::encode(request));
        async move {
            timeout(CHANGE_TIMEOUT, call)
                .await
                .map_err(|_| format!("{operation} may not have completed"))?
                .map(drop)
                .map_err(failure)
        }
    };
    let result = match &op {
        Op::Archive(_) | Op::RemoveWorkspace(_) | Op::Unarchive(_) | Op::Delete(_) => {
            unreachable!()
        }
        Op::Pin(id) => change("session.pin", id, None).await,
        Op::Unpin(id) => change("session.unpin", id, None).await,
        Op::Rename(id, title) => change("session.rename", id, Some(json!({"title":title}))).await,
        Op::Search { query, serial } => {
            let found = crate::session::sessions(client, location, Some(query)).await;
            return Outcome::Searched {
                query: query.clone(),
                serial: *serial,
                result: found.map_err(|error| error.to_string()),
            };
        }
        Op::Activity => return Outcome::Activity(activity(client, known).await),
    };
    Outcome::Changed(op, result)
}

enum Delivery {
    Confirmed,
    Rejected(String),
    Unconfirmed,
}

async fn send_change(client: &Client, op: &Op, command: &str, deadline: Duration) -> Delivery {
    let Some((id, desired)) = op.lifecycle() else {
        unreachable!()
    };
    let mut request = json!({"params":{"sessionID":id}});
    let operation = match desired {
        Lifecycle::Deleted => {
            request["params"]["commandID"] = json!(command);
            "session.remove"
        }
        Lifecycle::Removed => {
            request["payload"] = json!({"removed":true});
            "session.archive"
        }
        Lifecycle::Archived => "session.archive",
        Lifecycle::Active => "session.unarchive",
    };
    match timeout(
        deadline,
        client.call(operation, Scope::Session(id.into()), wire::encode(request)),
    )
    .await
    {
        Ok(Ok(_)) => Delivery::Confirmed,
        Ok(Err(Error::Server { type_name, .. }))
            if desired == Lifecycle::Deleted && type_name == "ycoding.v5.SessionNotFoundError" =>
        {
            Delivery::Confirmed
        }
        Ok(Err(Error::Unknown)) | Err(_) => check_change(client, id, desired).await,
        Ok(Err(error)) => Delivery::Rejected(failure(error)),
    }
}

async fn check_change(client: &Client, id: &str, desired: Lifecycle) -> Delivery {
    let result = wire::read(
        client,
        "session.get",
        Scope::Session(id.to_owned()),
        json!({"params":{"sessionID":id}}),
    )
    .await;
    match result {
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound && desired == Lifecycle::Deleted =>
        {
            Delivery::Confirmed
        }
        Ok(value)
            if field(&value["data"], "id") == Some(id)
                && Changes::default().state(&value["data"]) == desired =>
        {
            Delivery::Confirmed
        }
        _ => Delivery::Unconfirmed,
    }
}

pub(crate) async fn perform_change(
    client: &Client,
    op: Op,
    command: String,
    read_only: bool,
) -> Outcome {
    let result = if read_only {
        let Some((id, desired)) = op.lifecycle() else {
            unreachable!()
        };
        check_change(client, id, desired).await
    } else {
        send_change(client, &op, &command, CHANGE_TIMEOUT).await
    };
    match result {
        Delivery::Confirmed => Outcome::Settled(op, command, Ok(())),
        Delivery::Rejected(error) => Outcome::Settled(op, command, Err(error)),
        Delivery::Unconfirmed => Outcome::Unconfirmed(op, command),
    }
}

#[cfg(test)]
async fn remove(client: &Client, id: &str, deadline: Duration) -> Result<(), String> {
    let command = crate::session::new_id("remove").map_err(|error| error.to_string())?;
    match send_change(client, &Op::Delete(id.into()), &command, deadline).await {
        Delivery::Confirmed => Ok(()),
        Delivery::Rejected(error) => Err(error),
        Delivery::Unconfirmed => Err("Deletion unconfirmed".into()),
    }
}

async fn activity(client: &Client, mut known: Vec<Value>) -> Activity {
    let deadline = Instant::now() + wire::READ_TIMEOUT;
    let (pinned, decisions, outstanding) = futures_util::join!(
        wire::read(
            client,
            "session.list",
            Scope::Machine,
            json!({"query":{"parentID":null,"background":"exclude","order":"pinned","limit":50}}),
        ),
        wire::read(client, "decision.list", Scope::Machine, json!({})),
        wire::read(
            client,
            "session.outstanding",
            Scope::Machine,
            json!({"query":{}})
        ),
    );
    let pinned = pinned
        .ok()
        .and_then(|mut value| value["data"]["data"].as_array_mut().map(std::mem::take));
    if let Some(items) = &pinned {
        for session in items {
            if field(session, "id").is_some()
                && session["parentID"].is_null()
                && !known.iter().any(|item| item["id"] == session["id"])
            {
                known.push(session.clone());
            }
        }
    }
    let ids = |value: &Value, key: &str| {
        value[key].as_array().map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<BTreeSet<_>>()
        })
    };
    let decided = decisions.ok().and_then(|value| {
        value["data"].as_array().map(|items| {
            items
                .iter()
                .filter_map(|item| field(item, "sessionID").map(str::to_owned))
                .collect::<BTreeSet<_>>()
        })
    });
    let outstanding = outstanding.ok();
    let queued = outstanding.as_ref().and_then(|value| ids(value, "waiting"));
    let busy = outstanding.as_ref().and_then(|value| ids(value, "running"));
    let waiting_ids = match (decided, queued) {
        (Some(decided), Some(queued)) => Some(decided.into_iter().chain(queued).collect()),
        _ => None,
    };
    let (waiting, running) =
        resolve_activity(&known, waiting_ids, busy, deadline, |id| async move {
            session_info(client, &id).await
        })
        .await;
    let mut roots = Vec::<Value>::new();
    let mut ids_of = |found: Option<Vec<Value>>| {
        found.map(|found| {
            found
                .into_iter()
                .filter_map(|root| {
                    let id = field(&root, "id")?.to_owned();
                    if !roots.iter().any(|item| item["id"] == root["id"]) {
                        roots.push(root);
                    }
                    Some(id)
                })
                .collect::<BTreeSet<_>>()
        })
    };
    let waiting = ids_of(waiting);
    let running = ids_of(running);
    let places = running
        .iter()
        .flatten()
        .filter_map(|id| {
            roots
                .iter()
                .find(|root| field(root, "id") == Some(id.as_str()))
        })
        .filter(|root| route_label(&root["model"]).is_none())
        .filter_map(session_place)
        .collect::<BTreeSet<_>>();
    let defaults = futures_util::future::join_all(places.into_iter().map(|place| async move {
        let read = timeout(
            deadline.saturating_duration_since(Instant::now()),
            defaults_at(client, place.clone()),
        )
        .await;
        (place, read.unwrap_or(Err(())))
    }))
    .await
    .into_iter()
    .collect();
    Activity {
        defaults,
        pinned,
        roots,
        waiting,
        running,
        dot_threads: None,
    }
}

async fn session_info(client: &Client, id: &str) -> Result<Option<Value>, ()> {
    match wire::read(
        client,
        "session.get",
        Scope::Session(id.to_owned()),
        json!({"params":{"sessionID":id}}),
    )
    .await
    {
        Ok(mut response) => {
            let info = response["data"].take();
            if field(&info, "id") != Some(id) {
                return Err(());
            }
            Ok(Some(info))
        }
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
            ) =>
        {
            Ok(None)
        }
        Err(_) => Err(()),
    }
}

async fn resolve_activity<F, Fut>(
    known: &[Value],
    waiting: Option<BTreeSet<String>>,
    running: Option<BTreeSet<String>>,
    deadline: Instant,
    load: F,
) -> (Option<Vec<Value>>, Option<Vec<Value>>)
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = Result<Option<Value>, ()>>,
{
    let cache = std::cell::RefCell::new(std::collections::HashMap::new());
    let resolve = async |list: Option<BTreeSet<String>>| {
        let list = list?;
        let loaded = futures_util::future::try_join_all(list.iter().map(|id| {
            resolve_root(id, known, |current| {
                let mut cache = cache.borrow_mut();
                cache
                    .entry(current.clone())
                    .or_insert_with(|| load(current).boxed_local().shared())
                    .clone()
            })
        }));
        timeout(deadline.saturating_duration_since(Instant::now()), loaded)
            .await
            .ok()?
            .ok()
            .map(|values| values.into_iter().flatten().collect())
    };
    futures_util::join!(resolve(waiting), resolve(running))
}

async fn resolve_root<F, Fut>(id: &str, known: &[Value], mut load: F) -> Result<Option<Value>, ()>
where
    F: FnMut(String) -> Fut,
    Fut: std::future::Future<Output = Result<Option<Value>, ()>>,
{
    let mut current = id.to_owned();
    for _ in 0..16 {
        let info = if let Some(session) = known
            .iter()
            .find(|item| field(item, "id") == Some(current.as_str()))
        {
            session.clone()
        } else {
            let Some(info) = load(current.clone()).await? else {
                return Ok(None);
            };
            info
        };
        if field(&info, "id") != Some(current.as_str()) {
            return Err(());
        }
        if info["origin"] == "dots-unattributed" {
            return Ok(None);
        }
        let Some(parent) = field(&info, "parentID").map(str::to_owned) else {
            return Ok(Some(info));
        };
        current = parent;
    }
    Err(())
}

pub(crate) fn apply(app: &mut App, outcome: Outcome) -> bool {
    let outcome = match outcome {
        Outcome::Settled(op, token, result) => {
            if command(app, &op).as_deref() != Some(token.as_str()) {
                return false;
            }
            Outcome::Changed(op, result)
        }
        Outcome::Unconfirmed(op, token) => {
            if let Some((id, _)) = op.lifecycle()
                && let Some(pending) = app.switcher.changes.pending.get_mut(id)
                && pending.command == token
            {
                pending.collecting = false;
                pending.next =
                    Instant::now() + Duration::from_millis(500u64 << pending.attempts.min(5));
                if pending.attempts == 0 {
                    app.status("Session change unconfirmed · checking the runtime", false);
                } else if pending.attempts == 5 {
                    app.status("Session change unconfirmed · reconnect to check", true);
                }
            }
            return false;
        }
        other => other,
    };
    match outcome {
        Outcome::Settled(..) | Outcome::Unconfirmed(..) => unreachable!(),
        Outcome::Searched {
            query,
            serial,
            result,
        } => {
            if serial != app.switcher.search_serial
                || !matches!(&app.modal, Modal::Sessions(select) if select.filter.text() == query)
            {
                return false;
            }
            app.switcher.searching = None;
            app.switcher.search = Some((query, result));
            false
        }
        Outcome::Activity(activity) => {
            app.switcher.activity_changes = None;
            if let Some(pinned) = activity.pinned {
                app.switcher.pinned = pinned;
            }
            if activity.waiting.is_some() || activity.running.is_some() {
                let retained = app.switcher.roots.drain(..).filter(|root| {
                    field(root, "id").is_some_and(|id| {
                        (activity.waiting.is_none() && app.switcher.waiting.contains(id))
                            || (activity.running.is_none() && app.switcher.running.contains(id))
                    })
                });
                let mut roots = activity.roots;
                for root in retained {
                    if !roots.iter().any(|item| item["id"] == root["id"]) {
                        roots.push(root);
                    }
                }
                app.switcher.roots = roots;
            }
            if let Some(waiting) = activity.waiting {
                app.switcher.waiting = waiting;
            }
            if let Some(running) = activity.running {
                if app.online {
                    app.switcher.live_running = running.clone();
                }
                app.switcher.running = running;
                app.switcher.activity_at = Some(crate::session::epoch_millis());
            }
            if let Some(dot_threads) = activity.dot_threads {
                app.switcher.dot_threads = dot_threads;
            }
            for (place, read) in activity.defaults {
                if read.is_ok() || !matches!(app.switcher.defaults.get(&place), Some(Ok(_))) {
                    app.switcher.defaults.insert(place, read);
                }
            }
            false
        }
        Outcome::Changed(Op::Rename(id, title), Ok(())) => {
            apply_renamed_title(app, &id, &title);
            if app.switcher.renaming.as_ref() == Some(&id) {
                app.switcher.renaming = None;
                app.actions.prompt = None;
            }
            true
        }
        Outcome::Changed(op, Ok(())) => {
            if let Some((id, desired)) = op.lifecycle() {
                if !app.switcher.changes.pending.contains_key(id)
                    && matches!(desired, Lifecycle::Removed | Lifecycle::Archived)
                    && app.switcher.changes.prior(id) == Some(Lifecycle::Active)
                    && !active_close_matches(app, id)
                {
                    return false;
                }
                commit(app, id, desired);
                if desired != Lifecycle::Active {
                    ack_active_close(app, id);
                }
                app.status(
                    match desired {
                        Lifecycle::Active => "Session restored",
                        Lifecycle::Archived => {
                            "Session archived · restore in Session library › Archived"
                        }
                        Lifecycle::Removed => {
                            "Session removed · restore in Session library › Removed"
                        }
                        Lifecycle::Deleted => "Session deleted",
                    },
                    false,
                );
            }
            true
        }
        Outcome::Changed(op, Err(error)) => {
            if let Some((id, _)) = op.lifecycle() {
                app.switcher.changes.pending.remove(id);
            }
            let action = match op {
                Op::Archive(id) => {
                    fail_active_close(app, &id);
                    "archive session"
                }
                Op::RemoveWorkspace(id) => {
                    fail_active_close(app, &id);
                    "remove session from workspace"
                }
                Op::Unarchive(_) => "restore session",
                Op::Pin(_) | Op::Unpin(_) => "update pin",
                Op::Delete(id) => {
                    fail_active_close(app, &id);
                    if app.switcher.deleting.as_deref() == Some(id.as_str()) {
                        app.switcher.deleting = None;
                    }
                    "delete session"
                }
                Op::Rename(..) => "rename session",
                Op::Search { .. } | Op::Activity => return false,
            };
            toast(
                app,
                Variant::Error,
                None,
                format!("Failed to {action}: {error}"),
                5000,
            );
            true
        }
    }
}

pub(crate) fn apply_renamed_title(app: &mut App, id: &str, title: &str) {
    let value = Value::String(title.to_owned());
    if app.id.as_deref() == Some(id) {
        app.transcript.info["title"] = value.clone();
    }
    for item in app
        .list
        .iter_mut()
        .chain(app.switcher.pinned.iter_mut())
        .chain(app.switcher.roots.iter_mut())
    {
        if field(item, "id") == Some(id) {
            item["title"] = value.clone();
        }
    }
}

pub(crate) fn begin_active_close(app: &mut App, id: &str) {
    if app.id.as_deref() == Some(id) {
        app.switcher.active_close = Some(ActiveClose::Pending {
            session: id.to_owned(),
            closed_reason: None,
        });
    }
}

fn active_close_matches(app: &App, id: &str) -> bool {
    matches!(
        app.switcher.active_close.as_ref(),
        Some(ActiveClose::Pending { session, .. } | ActiveClose::AwaitingClose { session })
            if session == id
    )
}

fn ack_active_close(app: &mut App, id: &str) {
    match app.switcher.active_close.take() {
        Some(ActiveClose::Pending {
            session,
            closed_reason: Some(_),
        }) if session == id => {}
        Some(ActiveClose::Pending {
            session,
            closed_reason: None,
        }) if session == id && app.id.as_deref() == Some(id) => {
            app.switcher.active_close = Some(ActiveClose::AwaitingClose { session });
        }
        other => {
            if let Some(state) = other
                && !matches!(
                    &state,
                    ActiveClose::Pending { session, .. } | ActiveClose::AwaitingClose { session }
                        if session == id
                )
            {
                app.switcher.active_close = Some(state);
            }
        }
    }
}

fn fail_active_close(app: &mut App, id: &str) {
    match app.switcher.active_close.take() {
        Some(ActiveClose::Pending {
            session,
            closed_reason: Some(reason),
        }) if session == id => {
            if app.id.as_deref() == Some(id) {
                app.session_sync_error = Some(format!("Session stream closed: {reason}"));
            }
        }
        Some(ActiveClose::Pending { session, .. } | ActiveClose::AwaitingClose { session })
            if session == id => {}
        other => app.switcher.active_close = other,
    }
}

pub(crate) fn on_active_session_ended(app: &mut App, id: &str, reason: &'static str) -> bool {
    if reason != "track ended" {
        if active_close_matches(app, id) {
            clear_active_close(app);
        }
        return false;
    }
    match app.switcher.active_close.take() {
        Some(ActiveClose::Pending {
            session,
            closed_reason: _,
        }) if session == id => {
            app.switcher.active_close = Some(ActiveClose::Pending {
                session,
                closed_reason: Some(reason),
            });
            true
        }
        Some(ActiveClose::AwaitingClose { session }) if session == id => true,
        other => {
            app.switcher.active_close = other;
            false
        }
    }
}

pub(crate) fn clear_active_close(app: &mut App) {
    app.switcher.active_close = None;
}

pub(crate) fn begin_activity(app: &mut App) {
    app.switcher.activity_changes = Some(BTreeSet::new());
}

pub(crate) fn apply_stale_activity(app: &mut App, mut activity: Activity) {
    let Some(changes) = app.switcher.activity_changes.take() else {
        return;
    };
    if let Some(running) = &mut activity.running {
        for id in changes {
            if app.switcher.running.contains(&id) {
                running.insert(id);
            } else {
                running.remove(&id);
            }
        }
    }
    apply(app, Outcome::Activity(activity));
}

struct Library {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    list: usize,
    top: usize,
    first: usize,
    gap: usize,
    visible: usize,
}

impl Library {
    fn new(size: (usize, usize), count: usize, selected: usize) -> Self {
        let (x, y, width, height) = dialog::page_geometry(size);
        let list = if count > 0 && width >= 94 {
            width * 51 / 100
        } else {
            width
        };
        let top = if height > 7 {
            4
        } else {
            height.saturating_sub(1).min(2)
        };
        let gap = if height <= 10 {
            1
        } else if count <= 5 && height >= 26 {
            4
        } else if count < 7 && height > 20 {
            3
        } else {
            2
        };
        let footer = if height > 7 {
            2 + usize::from(width < 47)
        } else {
            0
        };
        let room = height.saturating_sub(top + footer);
        let visible = (room / gap).max(1);
        let first = selected
            .saturating_sub(visible / 2)
            .min(count.saturating_sub(visible));
        Self {
            x,
            y,
            width,
            height,
            list,
            top,
            first,
            gap,
            visible,
        }
    }

    fn hint_row(&self) -> usize {
        self.height
            .saturating_sub(if self.width < 47 { 3 } else { 1 })
    }

    fn hit(&self, row: usize, col: usize, count: usize) -> Option<usize> {
        if !(self.x..self.x + self.list).contains(&col) || row >= self.y + self.height {
            return None;
        }
        let offset = row.checked_sub(self.y + self.top)?;
        let slot = offset / self.gap;
        let index = self.first + slot;
        (slot < self.visible
            && index < count
            && offset % self.gap < if self.gap > 2 { 2 } else { 1 })
        .then_some(index)
    }
}

fn hint_actions(app: &App, width: usize) -> Vec<(usize, String, Option<Key>)> {
    let mut at = if width < 47 { 0 } else { 28 };
    let mut controls = Vec::new();
    for (binding, name) in HINTS {
        let Some(shortcut) = app.keymap.label(binding, false) else {
            continue;
        };
        let label = format!("{} {name}", shortcut.replace('⌃', "ctrl+"));
        let end = at + terminal::cell_width(&label);
        if end > width {
            continue;
        }
        let key = app
            .keymap
            .replay(binding, false)
            .and_then(|keys| (keys.len() == 1).then(|| keys[0].clone()));
        controls.push((at, label, key));
        at = end + 2;
    }
    controls
}

pub(crate) fn panel(app: &App, select: &Select, size: (usize, usize)) -> Panel {
    if let Some((id, title, choice)) = &app.switcher.archiving {
        let panel = archive_panel(title, *choice, size);
        let (x, y, width, height) = dialog::page_geometry(size);
        if width >= 28 && height >= 8 {
            let start = panel.y + panel.lines.len() - 3;
            let hits = (0..3)
                .map(|offset| crate::atelier::Hotspot {
                    row: start + offset - y,
                    cols: panel.x - x..panel.x - x + panel.width,
                    intent: crate::atelier::Intent::Item(
                        format!("archive:{id}:{offset}"),
                        vec![Key::Click {
                            row: start + offset,
                            col: panel.x + 6,
                        }],
                    ),
                })
                .collect();
            crate::atelier::page_hits(app, size, 0, hits);
        }
        return panel;
    }
    let now = app
        .transcript
        .clock
        .unwrap_or_else(crate::session::epoch_millis);
    let filter = select.filter.text();
    let records = sessions(app, &filter);
    let count = records.len();
    let layout = Library::new(size, count, select.selected);
    let Library {
        x,
        y,
        width,
        height,
        list,
        top,
        first,
        gap,
        visible,
    } = layout;
    let preview = width > list;
    let mut hits = Vec::new();
    let mut hit = |at: usize, start: usize, end: usize, id: String, key: Key| {
        if width >= 28 && height >= 8 && at < height && start < end && end <= width {
            hits.push(crate::atelier::Hotspot {
                row: at,
                cols: start..end,
                intent: crate::atelier::Intent::Item(id, vec![key]),
            });
        }
    };
    let machine = terminal::safe(&machine(app));
    let shown = records.get(select.selected).copied();
    let mut cursor = None;
    let mut rows = vec![Vec::<(usize, String, ContentStyle)>::new(); height];
    let mut put = |row: usize, col: usize, text: &str, ink: Color, bold: bool| {
        let limit = if col < list && row + 2 < height {
            list
        } else {
            width
        };
        if let Some(line) = rows.get_mut(row)
            && col < limit
        {
            line.push((
                col,
                terminal::trim_cells(&terminal::safe(text), limit - col),
                style(ink, BACKGROUND, bold),
            ));
        }
    };
    let heading_y = usize::from(top > 2);
    let head = if app.choosing_session() {
        "Choose a Session".to_owned()
    } else {
        match app.switcher.tab {
            1 => "Archiving keeps history recoverable.".to_owned(),
            2 => "Restore a Session to this workspace.".to_owned(),
            _ => format!("{machine} · {}", project(&app.location.directory)),
        }
    };
    let amount = format!("{count:02}");
    let right = list.saturating_sub(amount.len());
    put(
        heading_y,
        0,
        &terminal::trim_cells(&head, right.saturating_sub(1)),
        TEXT,
        true,
    );
    put(heading_y, right, &amount, SUBDUED, false);
    if !filter.is_empty() && top >= 2 {
        let query = terminal::safe(&filter);
        let room = list.saturating_sub(4);
        let text = terminal::trim_cells(&query, room);
        put(top - 1, 0, "⌕", ACTIVE, true);
        put(top - 1, 2, &text, TEXT, false);
        if room > 0 {
            cursor = Some((x + 2 + select.filter.cursor_cells().min(room), y + top - 1));
        }
    } else if top >= 4 && count > visible {
        let position = format!("{}/{count}", select.selected.saturating_add(1).min(count));
        put(
            top - 1,
            list.saturating_sub(position.len()),
            &position,
            SUBDUED,
            false,
        );
    }
    let slots = quick_slots(app);
    let mut highlights = Vec::new();
    if records.is_empty() {
        let (message, ink) = empty(app, &filter);
        for (i, line) in terminal::wrap_words(&message, list.max(1))
            .into_iter()
            .take(height.saturating_sub(top + 2).max(1))
            .enumerate()
        {
            put(top + i, 0, &line, ink, false);
        }
    }
    for (i, &(session, category)) in records.iter().enumerate().skip(first).take(visible) {
        let at = top + (i - first) * gap;
        if gap >= 2 && filter.is_empty() && (i == first || records[i - 1].1 != category) {
            let room = if i == first && count > visible {
                list.saturating_sub(format!("{count}/{count}").len() + 1)
            } else {
                list
            };
            let heading = terminal::trim_cells(&crate::chrome::small_caps(category), room);
            put(at - 1, 0, &heading, SUBDUED, true);
        }
        let id = field(session, "id").unwrap_or_default();
        for row in at..at + if gap > 2 { 2 } else { 1 } {
            hit(
                row,
                0,
                list,
                format!("session:{id}"),
                Key::Click {
                    row: row + y,
                    col: x,
                },
            );
        }
        let selected = i == select.selected;
        let deleting = app.switcher.deleting.as_deref() == Some(id);
        let pending = app.switcher.changes.pending.get(id);
        let marker = if waiting(app, session) {
            Some(("?", WARNING))
        } else if running(app, session) {
            let frames = &crate::projects::SPINNER;
            let frame = if app.settings.animations() {
                crate::ink::step(now) % frames.len()
            } else {
                0
            };
            Some((frames[frame], SUBDUED))
        } else {
            slots
                .iter()
                .take(9)
                .position(|slot| slot == id)
                .map(|slot| (["1", "2", "3", "4", "5", "6", "7", "8", "9"][slot], SLOT))
        };
        if selected {
            highlights.push(at);
            put(at, 0, "▌", if deleting { ERROR } else { ACTIVE }, true);
            if gap > 2 {
                highlights.push(at + 1);
                put(at + 1, 0, "▌", ACTIVE, true);
            }
        }
        let start = if let Some((glyph, color)) = marker {
            put(at, 3, glyph, color, false);
            5
        } else {
            2
        };
        let updated = session["time"]["updated"]
            .as_u64()
            .map(|time| relative(time, now))
            .unwrap_or_default();
        let status = session_description(session, &updated);
        let directory = field(&session["location"], "directory").unwrap_or_default();
        let folder = if directory.is_empty() || directory == app.location.directory {
            String::new()
        } else {
            format!(" · {}", project(directory))
        };
        let description = if let Some(pending) = pending {
            pending_row_label(pending).to_owned()
        } else if deleting {
            format!("Press {} again to confirm", shortcut(app, "session_delete"))
        } else if !preview {
            format!("{status} · {machine}{folder}")
        } else if matches!(category, "Running" | "Waiting for action")
            && session["origin"] != "dots-executor"
        {
            format!("{category}{folder}")
        } else {
            format!("{status}{folder}")
        };
        let limit = list.saturating_sub(start + 8);
        let detail = terminal::trim_cells(&terminal::safe(&description), limit);
        let right = list.saturating_sub(4 + terminal::cell_width(&detail));
        let name = terminal::trim_cells(
            &terminal::safe(title(session)),
            right.saturating_sub(start + 1),
        );
        put(at, start, &name, TEXT, selected);
        put(
            at,
            right,
            &detail,
            if deleting {
                ERROR
            } else if selected {
                ACTIVE
            } else {
                SUBDUED
            },
            false,
        );
        if list >= 12 {
            put(
                at,
                list - 2,
                "›",
                if selected { ACTIVE } else { SUBDUED },
                false,
            );
        }
        if gap > 2 {
            let detail = if deleting {
                "Deletes this Session and its descendants. Esc cancels.".to_owned()
            } else {
                format!("{} · {}", machine, short_session_id(id))
            };
            put(
                at + 1,
                2,
                &detail,
                if deleting { ERROR } else { SUBDUED },
                false,
            );
        }
    }
    if preview {
        let z = list + 5;
        let last = width.saturating_sub(1);
        put(1, z, "SESSION PREVIEW", SUBDUED, true);
        put(1, last, "◇", ACTIVE, false);
        if let Some((row, group)) = shown {
            let id = field(row, "id").unwrap_or_default();
            let directory = field(&row["location"], "directory").unwrap_or_default();
            let value = match app.switcher.changes.state(row) {
                Lifecycle::Archived => "Archived",
                Lifecycle::Removed => "Removed",
                Lifecycle::Deleted => "Deleted",
                Lifecycle::Active => state(app, id),
            };
            put(3, z, title(row), TEXT, true);
            put(4, z, value, INFO, true);
            if matches!(group, "Archived" | "Removed") {
                put(5, z, "Restore", ACTIVE, true);
            }
            let fields = [
                ("PROJECT", project(directory)),
                ("MACHINE", machine.clone()),
                ("SESSION", short_session_id(id)),
                ("WORKSPACE", directory.to_owned()),
                ("GROUP", group.to_owned()),
            ];
            let mut next = 6;
            for (name, value) in fields.into_iter().filter(|(_, v)| !v.is_empty()) {
                if next + 2 >= height {
                    break;
                }
                put(next, z, name, SUBDUED, true);
                put(next, z + 10, &value, TEXT, false);
                next += 2;
            }
            if app.switcher.deleting.as_deref() == Some(id) {
                for (n,line) in terminal::wrap_words("Delete this Session and its descendants permanently? Separate forks are kept. Esc cancels.",width.saturating_sub(z).max(1)).iter().enumerate() {
                    if next+n+2<height {put(next+n,z,line,ERROR,true);}
                }
            }
        }
    }
    if height > 7 {
        let mut at = 0;
        if filter.is_empty() {
            for (idx, tab) in TABS.iter().enumerate() {
                let active = usize::from(app.switcher.tab) == idx;
                put(
                    height - 2,
                    at,
                    &format!("{}{}", if active { "▌" } else { " " }, tab),
                    if active { ACTIVE } else { SUBDUED },
                    active,
                );
                if !active {
                    hit(
                        height - 2,
                        at,
                        at + tab.len() + 1,
                        format!("library:{tab}"),
                        if (usize::from(app.switcher.tab) + 1) % TABS.len() == idx {
                            Key::Tab
                        } else {
                            Key::BackTab
                        },
                    );
                }
                at += tab.len() + 3;
            }
        } else {
            put(height - 2, 0, "Search · all sessions", SUBDUED, false);
        }
        if width >= 47 {
            put(height - 2, 32, "New chat ctrl+t", TEXT, true);
            hit(height - 2, 32, 47, "library:new".into(), Key::Ctrl('t'));
        }
        if width >= 67 {
            put(height - 2, 49, "this machine only", SUBDUED, false);
        }
        if let Some(message) = pending_status(app) {
            put(height - 1, 0, message, WARNING, true);
        } else if let Some(id) = shown.and_then(|(row, _)| field(row, "id")) {
            put(height - 1, 0, "ctrl+o Manage  enter Open", TEXT, false);
            hit(height - 1, 0, 13, format!("manage:{id}"), Key::Ctrl('o'));
            hit(height - 1, 15, 25, format!("open:{id}"), Key::Enter);
            let hints = layout.hint_row();
            for (at, label, action) in hint_actions(app, width) {
                put(hints, at, &label, SUBDUED, false);
                if let Some(key) = action {
                    hit(
                        hints,
                        at,
                        at + terminal::cell_width(&label),
                        format!("{label}:{id}"),
                        key,
                    );
                }
            }
        }
    }
    crate::atelier::page_hits(app, size, 0, hits);
    let lines = rows
        .into_iter()
        .enumerate()
        .map(|(index, mut spans)| {
            spans.sort_by_key(|(at, _, _)| *at);
            let mut line = dialog::row(width, spans);
            let highlighted = highlights.contains(&index);
            paint(&mut line, width, |column, (ink, _)| {
                ink.background_color = Some(if highlighted && column < list {
                    SELECTED
                } else if preview && column >= list + 3 && index + 2 < height {
                    CHROME
                } else {
                    BACKGROUND
                });
            });
            line
        })
        .collect();
    Panel {
        x,
        y,
        width,
        lines,
        cursor,
    }
}

fn machine(app: &App) -> String {
    let host = crate::manage::host(app);
    dialog::truncate(host.strip_suffix(".local").unwrap_or(&host), 20)
}

fn project(directory: &str) -> String {
    std::path::Path::new(directory).file_name().map_or_else(
        || directory.to_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

fn short_session_id(id: &str) -> String {
    let count = id.chars().count();
    if count <= 12 {
        return id.to_owned();
    }
    let tail: String = id.chars().skip(count - 8).collect();
    format!("…{tail}")
}

pub(crate) fn unloaded(app: &App) -> bool {
    app.session_list_error.is_some()
        && app.list.is_empty()
        && matches!(&app.modal, Modal::Sessions(select) if select.filter.text().is_empty())
}

fn empty(app: &App, filter: &str) -> (String, Color) {
    if filter.is_empty() {
        return match &app.session_list_error {
            Some(error) if app.list.is_empty() => {
                (format!("{} · r retry", crate::terminal::safe(error)), ERROR)
            }
            _ => ("No sessions available".into(), SUBDUED),
        };
    }
    match &app.switcher.search {
        Some((query, Err(_))) if query == filter => (
            "Could not search sessions. Change the search to try again.".into(),
            ERROR,
        ),
        Some((query, Ok(_))) if query == filter => ("No sessions found".into(), SUBDUED),
        _ => ("Searching sessions…".into(), SUBDUED),
    }
}

fn shortcut(app: &App, name: &str) -> String {
    app.keymap.display(name).replace('⌃', "ctrl+")
}

pub(crate) fn paint(
    line: &mut Line,
    width: usize,
    mut edit: impl FnMut(usize, &mut (ContentStyle, String)),
) {
    let mut cells = terminal::cells(line, width);
    for (column, cell) in cells.iter_mut().enumerate() {
        edit(column, cell);
    }
    let mut spans: Vec<(ContentStyle, String)> = Vec::new();
    for (style, text) in cells {
        match spans.last_mut() {
            Some((last, value)) if *last == style => value.push_str(&text),
            _ => spans.push((style, text)),
        }
    }
    line.text = spans.iter().map(|(_, text)| text.as_str()).collect();
    line.spans = spans;
}

fn archive_panel(title: &str, choice: u8, size: (usize, usize)) -> Panel {
    let (pane_x, pane_y, pane_width, pane_height) = dialog::page_geometry(size);
    let width = pane_width.min(78);
    let x = pane_x + pane_width.saturating_sub(width) / 2;
    let blank = || dialog::row(width, Vec::new());
    let mut lines = vec![
        blank(),
        blank(),
        dialog::row(
            width,
            vec![(
                3,
                "Archive or remove session".into(),
                style(TEXT, PANEL, false),
            )],
        ),
        blank(),
        blank(),
        blank(),
    ];
    let message = format!(
        "Archive “{}” or remove it from the workspace? Both are reversible: you can restore it later. Neither deletes its history or project files.",
        terminal::safe(title)
    );
    lines.extend(
        crate::projects::wrap(&message, width.saturating_sub(7).max(1))
            .into_iter()
            .map(|line| dialog::row(width, vec![(3, line, style(SUBDUED, PANEL, false))])),
    );
    lines.extend([blank(), blank()]);
    let capacity = pane_height;
    lines.truncate(capacity.saturating_sub(3));
    for (index, label) in ["Cancel", "Archive", "Remove from workspace"]
        .into_iter()
        .enumerate()
    {
        let focused = usize::from(choice) == index;
        let bg = if focused { SELECTED } else { PANEL };
        let mut cells = Vec::new();
        if focused {
            cells.push((1, "▌".into(), style(ACTIVE, bg, false)));
        }
        let fg = if focused { TEXT } else { SUBDUED };
        cells.push((6, label.into(), style(fg, bg, focused)));
        let mut line = dialog::row(width, cells);
        if focused {
            for (span, _) in &mut line.spans {
                span.background_color = Some(SELECTED);
            }
        }
        lines.push(line);
    }
    lines.truncate(capacity);
    Panel {
        x,
        y: pane_y + pane_height.saturating_sub(lines.len()) / 2,
        width,
        lines,
        cursor: None,
    }
}

pub(crate) fn state(app: &App, id: &str) -> &'static str {
    if app.switcher.waiting.contains(id) {
        "waiting"
    } else if app.switcher.running.contains(id) || app.switcher.live_running.contains(id) {
        "running"
    } else {
        "idle"
    }
}

pub(crate) fn title(session: &Value) -> &str {
    field(session, "title").unwrap_or("Untitled Session")
}

pub(crate) fn is_removed(session: &Value) -> bool {
    session["time"]["removed"].is_number()
}

fn session_description(session: &Value, updated: &str) -> String {
    let mut parts = Vec::new();
    if session["origin"] == "dots-executor" {
        parts.push("Dots");
    }
    if is_removed(session) {
        parts.push("Removed");
    } else if session["time"]["archived"].is_number() {
        parts.push("Archived");
    }
    if !updated.is_empty() {
        parts.push(updated);
    }
    parts.join(" · ")
}

pub(crate) fn relative(updated: u64, now: u64) -> String {
    let minutes = now.saturating_sub(updated) / 60_000;
    if minutes < 60 {
        return format!("{minutes} min ago");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return format!("{hours} hr ago");
    }
    match hours / 24 {
        1 => "yesterday".into(),
        days => format!("{days} days ago"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_outcome_updates_active_title_and_lists_without_stream_event() {
        let id = "ses_rename_73";
        let mut app = App::new(
            Location {
                directory: "/tmp/ycoding/switcher-rename".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact(id.into()),
        );
        app.transcript.info = json!({"id": id, "title": "Acceptance workspace_core"});
        app.list = vec![json!({"id": id, "title": "Acceptance workspace_core"})];
        app.switcher.pinned = vec![json!({"id": id, "title": "Acceptance workspace_core"})];
        app.switcher.roots = vec![json!({"id": id, "title": "Acceptance workspace_core"})];
        app.switcher.renaming = Some(id.into());
        actions::open(&mut app, Form::Rename, "FixtureRenameCheck");

        assert!(apply(
            &mut app,
            Outcome::Changed(Op::Rename(id.into(), "FixtureRenameCheck".into()), Ok(())),
        ));
        assert!(app.switcher.renaming.is_none());
        assert!(app.actions.prompt.is_none());
        assert_eq!(app.transcript.info["title"], "FixtureRenameCheck");
        assert_eq!(app.list[0]["title"], "FixtureRenameCheck");
        assert_eq!(app.switcher.pinned[0]["title"], "FixtureRenameCheck");
        assert_eq!(app.switcher.roots[0]["title"], "FixtureRenameCheck");
        assert!(
            options(&app, "FixtureRenameCheck", 0)
                .iter()
                .any(|item| item.title == "FixtureRenameCheck")
        );
    }

    #[test]
    fn active_close_handles_sequencing_without_rearming_or_tracking_unrelated_ids() {
        let active = "ses_remove_73";
        let other = "ses_background";
        let mut app = App::new(
            Location {
                directory: "/tmp/ycoding/switcher-remove".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact(active.into()),
        );
        app.id = Some(active.into());

        begin_active_close(&mut app, other);
        assert!(!on_active_session_ended(&mut app, active, "track ended"));
        apply(
            &mut app,
            Outcome::Changed(Op::RemoveWorkspace(other.into()), Ok(())),
        );
        assert!(!on_active_session_ended(&mut app, active, "track ended"));

        begin_active_close(&mut app, active);
        assert!(on_active_session_ended(&mut app, active, "track ended"));
        apply(
            &mut app,
            Outcome::Changed(Op::RemoveWorkspace(active.into()), Ok(())),
        );
        assert!(app.session_sync_error.is_none());
        assert!(!on_active_session_ended(&mut app, active, "track ended"));

        begin_active_close(&mut app, active);
        apply(
            &mut app,
            Outcome::Changed(Op::RemoveWorkspace(active.into()), Ok(())),
        );
        assert!(on_active_session_ended(&mut app, active, "track ended"));
        assert!(!on_active_session_ended(&mut app, active, "track ended"));

        begin_active_close(&mut app, active);
        assert!(on_active_session_ended(&mut app, active, "track ended"));
        apply(
            &mut app,
            Outcome::Changed(Op::RemoveWorkspace(active.into()), Err("boom".into())),
        );
        assert_eq!(
            app.session_sync_error.as_deref(),
            Some("Session stream closed: track ended")
        );

        app.session_sync_error = None;
        begin_active_close(&mut app, active);
        clear_active_close(&mut app);
        assert!(!on_active_session_ended(&mut app, active, "track ended"));
    }

    #[compio::test]
    async fn uncertain_delete_settles_from_a_session_read() {
        let deadline = Duration::from_millis(200);
        let (client, mut peer) = crate::testing::peer().await;
        let (deleted, (remove_call, read_call)) =
            futures_util::join!(remove(&client, "ses_gone", deadline), async {
                let remove = peer.ignore().await;
                let read = peer
                    .reject(
                        "ycoding.v5.SessionNotFoundError",
                        json!({
                            "_tag": "SessionNotFoundError",
                            "sessionID": "ses_gone",
                            "message": "Session not found: ses_gone",
                        }),
                    )
                    .await;
                (remove, read)
            });
        assert_eq!(remove_call.0, "session.remove");
        let command = remove_call.1["params"]["commandID"].as_str().unwrap();
        assert!((1..=128).contains(&command.encode_utf16().count()));
        assert_eq!(
            remove_call.1,
            json!({"params":{"sessionID":"ses_gone","commandID":command}})
        );
        assert_eq!(
            read_call,
            (
                "session.get".to_owned(),
                json!({"params":{"sessionID":"ses_gone"}})
            )
        );
        assert_eq!(deleted, Ok(()));

        let (kept, (remove_call, read_call)) = futures_util::join!(
            remove(&client, "ses_kept", deadline),
            async {
                let remove = peer.ignore().await;
                let read = peer
                    .answer(json!({"data": {
                        "id": "ses_kept",
                        "projectID": "prj_kept",
                        "scope": "bound",
                        "cost": 0,
                        "tokens": {"input": 0, "output": 0, "reasoning": 0, "cache": {"read": 0, "write": 0}},
                        "time": {"created": 1, "updated": 1},
                        "title": "Kept",
                        "location": {"directory": "/tmp/ycoding/kept"},
                    }}))
                    .await;
                (remove, read)
            }
        );
        assert_eq!(remove_call.0, "session.remove");
        assert_eq!(read_call.0, "session.get");
        let pending = kept.unwrap_err();
        assert!(pending.contains("unconfirmed"), "{pending}");
        assert!(!pending.contains("was not deleted"), "{pending}");
        let _ = client.shutdown().await;
    }

    #[test]
    fn open_lists_the_executing_current_session_as_running_before_activity_loads() {
        let mut app = crate::browse::sample();
        app.id = Some("current".into());
        app.transcript.running = true;
        app.list = vec![
            json!({"id":"other", "title":"Other", "time":{"updated":3}}),
            json!({"id":"current", "title":"Current", "time":{"updated":1}}),
        ];
        open(&mut app);
        let categories = options(&app, "", 10)
            .into_iter()
            .map(|option| (option.title, option.category))
            .collect::<Vec<_>>();
        assert_eq!(
            categories,
            [
                ("Current".to_owned(), "Running".to_owned()),
                ("Other".to_owned(), "Recent".to_owned())
            ]
        );
        app.transcript.running = false;
        open(&mut app);
        assert!(app.switcher.running.is_empty());
    }

    fn categories(app: &App) -> Vec<(String, String)> {
        options(app, "", 10)
            .into_iter()
            .map(|option| (option.title, option.category))
            .collect()
    }

    fn event(kind: &str, session: &str) -> Value {
        json!({"type":kind,"data":{"sessionID":session}})
    }

    fn open_with_two() -> App {
        let mut app = crate::browse::sample();
        app.id = Some("current".into());
        app.list = vec![
            json!({"id":"other", "title":"Other", "time":{"updated":3}}),
            json!({"id":"current", "title":"Current", "time":{"updated":1}}),
        ];
        open(&mut app);
        app
    }

    #[test]
    fn library_search_coalesces_typing_and_ignores_old_replies_even_when_the_text_returns() {
        let mut app = open_with_two();
        let size = (110, 50);
        for ch in "Other".chars() {
            assert!(matches!(key(&mut app, Key::Char(ch), size), Next::None));
        }
        assert_eq!(chosen(&app, "Other", 0).as_deref(), Some("other"));
        let due = search_at(&app).expect("search wake");
        assert!(take_search(&mut app, due - Duration::from_millis(1)).is_none());
        assert_eq!(follow(&mut app), [Op::Activity]);
        let Some(Op::Search { query, serial }) = take_search(&mut app, due) else {
            panic!("one final search")
        };
        assert_eq!(query, "Other");
        assert!(take_search(&mut app, due).is_none());
        key(&mut app, Key::Char('x'), size);
        key(&mut app, Key::Backspace, size);
        let found = |serial, title: &str| Outcome::Searched {
            query: query.clone(),
            serial,
            result: Ok(vec![json!({"id":"remote","title":title})]),
        };
        apply(&mut app, found(serial, "Other stale"));
        assert_eq!(chosen(&app, "Other", 0).as_deref(), Some("other"));
        let due = search_at(&app).unwrap();
        let Some(Op::Search { serial: latest, .. }) = take_search(&mut app, due) else {
            panic!("changed query")
        };
        apply(&mut app, found(latest, "Other fresh"));
        apply(&mut app, found(serial, "Other stale"));
        let shown = options(&app, "Other", 10);
        assert!(shown.iter().any(|item| item.title == "Other fresh"));
        assert!(!shown.iter().any(|item| item.title == "Other stale"));
        key(&mut app, Key::Char('x'), size);
        key(&mut app, Key::Backspace, size);
        assert_eq!(chosen(&app, "Other", 0).as_deref(), Some("other"));
        for _ in 0..5 {
            key(&mut app, Key::Backspace, size);
        }
        assert!(search_at(&app).is_none());
        key(&mut app, Key::Paste("new".into()), size);
        let due = search_at(&app).unwrap();
        key(&mut app, Key::Escape, size);
        assert!(take_search(&mut app, due).is_none());
        open(&mut app);
        assert!(search_at(&app).is_none());
    }

    #[test]
    fn execution_started_event_moves_a_listed_session_to_running_in_an_open_switcher() {
        let mut app = open_with_two();
        assert_eq!(categories(&app)[0].1, "Recent");
        assert!(observe(
            &mut app,
            &event("session.execution.started", "other")
        ));
        assert_eq!(
            categories(&app),
            [
                ("Other".to_owned(), "Running".to_owned()),
                ("Current".to_owned(), "Recent".to_owned())
            ]
        );
        assert!(observe(
            &mut app,
            &event("session.execution.succeeded", "other")
        ));
        assert!(
            categories(&app)
                .iter()
                .all(|(_, category)| category == "Recent")
        );
        assert_eq!(categories(&app).len(), 2);
    }

    #[test]
    fn unknown_session_start_requests_a_refresh_without_inventing_a_row() {
        let mut app = open_with_two();
        assert!(observe(
            &mut app,
            &event("session.execution.started", "created_elsewhere")
        ));
        assert_eq!(categories(&app).len(), 2);
        assert!(app.switcher.running.contains("created_elsewhere"));
    }

    #[test]
    fn switcher_ignores_events_when_closed_or_unrelated() {
        let mut app = open_with_two();
        assert!(!observe(&mut app, &event("message.part.updated", "other")));
        app.modal = Modal::None;
        assert!(!observe(
            &mut app,
            &event("session.execution.started", "other")
        ));
        assert!(app.switcher.running.is_empty());
    }

    #[test]
    fn attention_events_request_a_refresh_of_waiting() {
        let mut app = open_with_two();
        assert!(observe(&mut app, &event("permission.asked", "other")));
        assert!(observe(&mut app, &event("question.replied", "other")));
    }

    #[test]
    fn index_running_events_before_open_display_running_and_spinner_immediately_on_open() {
        let mut app = crate::browse::sample();
        app.id = Some("current".into());
        app.transcript.clock = Some(0);
        app.list = vec![
            json!({"id":"other", "title":"Other", "time":{"updated":3}}),
            json!({"id":"current", "title":"Current", "time":{"updated":1}}),
        ];
        app.modal = Modal::None;
        assert!(!observe(
            &mut app,
            &json!({
                "type": "session.status",
                "data": {"sessionID": "other", "rootSessionID": "other", "status": {"type": "busy"}}
            })
        ));
        assert!(app.switcher.running.is_empty());

        open(&mut app);
        assert_eq!(
            categories(&app),
            [
                ("Other".to_owned(), "Running".to_owned()),
                ("Current".to_owned(), "Recent".to_owned())
            ]
        );
        let Modal::Sessions(select) = &app.modal else {
            panic!("expected open switcher modal");
        };
        let rendered = panel(&app, select, (100, 40));
        let lines = rendered
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            lines.contains(&crate::chrome::small_caps("Running")),
            "{lines}"
        );
        assert!(lines.contains("Other"), "{lines}");
        let other_row = rendered
            .lines
            .iter()
            .find(|line| line.text.starts_with("   ⠋ Other"))
            .unwrap();
        assert_eq!(
            terminal::cells(other_row, rendered.width)[3].1,
            crate::projects::SPINNER[0]
        );

        begin_activity(&mut app);
        assert!(observe(
            &mut app,
            &json!({
                "type": "session.execution.succeeded",
                "data": {"sessionID": "other_child", "rootSessionID": "other"}
            })
        ));
        assert!(
            app.switcher.running.contains("other"),
            "child completion must not clear root Running before authoritative Activity confirms"
        );

        apply_stale_activity(
            &mut app,
            Activity {
                running: Some(BTreeSet::from(["new_runner".into()])),
                waiting: Some(BTreeSet::from(["new_waiter".into()])),
                ..Default::default()
            },
        );
        assert!(app.switcher.running.contains("new_runner"));
        assert!(app.switcher.waiting.contains("new_waiter"));
        assert!(
            app.switcher.running.contains("other"),
            "stale Activity must not overwrite newer live Running state"
        );

        app.online = false;
        disconnected(&mut app);
        let Modal::Sessions(select) = &app.modal else {
            panic!("expected open switcher modal");
        };
        let offline = panel(&app, select, (100, 40));
        let offline_lines = offline
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !offline_lines.contains("Running"),
            "disconnected switcher must not render stale Running: {offline_lines}"
        );
    }

    #[test]
    fn running_rows_animate_and_respect_disabled_animations() {
        let mut app = crate::browse::sample();
        app.list = vec![
            json!({"id":"first", "title":"First running", "time":{"updated":2}}),
            json!({"id":"second", "title":"Second running", "time":{"updated":1}}),
        ];
        app.switcher.running = ["first".into(), "second".into()].into_iter().collect();
        let select = Select::default();
        let render = |app: &mut App, now| {
            app.transcript.clock = Some(now);
            let panel = panel(app, &select, (100, 40));
            ["First running", "Second running"].map(|title| {
                let row = panel
                    .lines
                    .iter()
                    .find(|line| {
                        line.text
                            .chars()
                            .skip(5)
                            .collect::<String>()
                            .starts_with(title)
                    })
                    .unwrap();
                terminal::cells(row, panel.width)[3].clone()
            })
        };
        let first = render(&mut app, 0);
        assert_eq!(first, render(&mut app, 249));
        let next = render(&mut app, 250);
        assert_ne!(first[0].1, next[0].1);
        assert_ne!(first[1].1, next[1].1);
        assert_eq!(
            first[0].0.foreground_color,
            Some(SUBDUED),
            "a selected row keeps its inks"
        );
        assert_eq!(first[1].0.foreground_color, Some(SUBDUED));
        app.apply_settings(crate::settings::Settings::with(json!({"animations":false})));
        let still = render(&mut app, 0);
        assert_eq!(still, render(&mut app, 250));
        assert!(!still[0].1.trim().is_empty());
        assert!(!still[1].1.trim().is_empty());
        assert_eq!(still[0].0.foreground_color, Some(SUBDUED));
        assert_eq!(still[1].0.foreground_color, Some(SUBDUED));
    }

    #[test]
    fn dots_executor_sessions_appear_with_origin_badge_and_unattributed_stay_hidden() {
        let now = 10 * 3_600_000;
        let mut app = crate::browse::sample();
        app.location.directory = "/srv/repo".into();
        app.transcript.clock = Some(now);
        app.list = vec![
            json!({
                "id": "ses_dots_recent",
                "title": "Dots thread",
                "origin": "dots-executor",
                "location": {"directory": "/srv/other"},
                "time": {"updated": now - 120_000},
            }),
            json!({
                "id": "ses_dots_archived",
                "title": "Old dots thread",
                "origin": "dots-executor",
                "location": {"directory": "/srv/repo"},
                "time": {"updated": now - 3_600_000, "archived": now - 1_800_000},
            }),
            json!({
                "id": "ses_dots_removed",
                "title": "Removed dots thread",
                "origin": "dots-executor",
                "location": {"directory": "/srv/repo"},
                "time": {"updated": now - 4_000_000, "archived": now - 2_000_000, "removed": now - 1_000_000},
            }),
            json!({
                "id": "ses_unattributed_recent",
                "title": "Normal looking title",
                "origin": "dots-unattributed",
                "location": {"directory": "/srv/repo"},
                "time": {"updated": now - 60_000},
            }),
            json!({
                "id": "ses_plain_titled",
                "title": "Dots · unattributed",
                "location": {"directory": "/srv/repo"},
                "time": {"updated": now - 180_000},
            }),
        ];
        app.switcher.pinned = vec![
            json!({
                "id": "ses_unattributed_pin",
                "title": "Pinned unattributed",
                "origin": "dots-unattributed",
                "location": {"directory": "/srv/repo"},
                "time": {"pinned": 5, "updated": now - 60_000},
            }),
            json!({
                "id": "ses_dots_pin",
                "title": "Pinned dots",
                "origin": "dots-executor",
                "location": {"directory": "/srv/repo"},
                "time": {"pinned": 10, "updated": now - 60_000},
            }),
        ];
        app.switcher.roots = vec![
            json!({
                "id": "ses_dots_waiting",
                "title": "Waiting dots",
                "origin": "dots-executor",
                "location": {"directory": "/srv/repo"},
                "time": {"updated": now - 60_000},
            }),
            json!({
                "id": "ses_dots_running",
                "title": "Running dots",
                "origin": "dots-executor",
                "location": {"directory": "/srv/repo"},
                "time": {"updated": now - 60_000},
            }),
            json!({
                "id": "ses_unattributed_waiting",
                "title": "Waiting unattributed",
                "origin": "dots-unattributed",
                "location": {"directory": "/srv/repo"},
                "time": {"updated": now - 60_000},
            }),
        ];
        app.switcher.waiting = ["ses_dots_waiting", "ses_unattributed_waiting"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        app.switcher.running = ["ses_dots_running"]
            .into_iter()
            .map(str::to_owned)
            .collect();

        let listed = sessions(&app, "");
        let ids: Vec<_> = listed
            .iter()
            .map(|(session, category)| (field(session, "id").unwrap(), *category))
            .collect();
        assert_eq!(
            ids,
            vec![
                ("ses_dots_pin", "Pinned"),
                ("ses_dots_waiting", "Waiting for action"),
                ("ses_dots_running", "Running"),
                ("ses_dots_recent", "Recent"),
                ("ses_plain_titled", "Recent"),
            ]
        );
        for (tab, expected) in [
            (1, ("ses_dots_archived", "Archived")),
            (2, ("ses_dots_removed", "Removed")),
        ] {
            app.switcher.tab = tab;
            let listed = sessions(&app, "")
                .iter()
                .map(|(session, category)| (field(session, "id").unwrap(), *category))
                .collect::<Vec<_>>();
            assert_eq!(listed, vec![expected]);
        }
        app.switcher.tab = 0;

        let opts = (0..3)
            .flat_map(|tab| {
                app.switcher.tab = tab;
                options(&app, "", now)
            })
            .collect::<Vec<_>>();
        app.switcher.tab = 0;
        let option = |title: &str| opts.iter().find(|opt| opt.title == title).unwrap();
        assert_eq!(
            option("Pinned dots").description.as_deref(),
            Some("Dots · 1 min ago")
        );
        assert_eq!(
            option("Waiting dots").description.as_deref(),
            Some("Dots · 1 min ago")
        );
        assert_eq!(
            option("Running dots").description.as_deref(),
            Some("Dots · 1 min ago")
        );
        assert_eq!(
            option("Dots thread").description.as_deref(),
            Some("Dots · 2 min ago")
        );
        assert_eq!(option("Dots thread").footer, "other");
        assert_eq!(
            option("Old dots thread").description.as_deref(),
            Some("Dots · Archived · 1 hr ago")
        );
        assert_eq!(
            option("Removed dots thread").description.as_deref(),
            Some("Dots · Removed · 1 hr ago")
        );
        assert_eq!(
            option("Dots · unattributed").description.as_deref(),
            Some("3 min ago")
        );

        let rendered = panel(&app, &Select::default(), (110, 60));
        let row = |needle: &str| {
            rendered
                .lines
                .iter()
                .find(|line| {
                    line.text
                        .split_once(needle)
                        .is_some_and(|(before, _)| terminal::cell_width(before) <= 5)
                })
                .unwrap_or_else(|| panic!("missing row containing {needle:?}"))
        };
        assert_eq!(
            terminal::cells(row("Pinned dots"), rendered.width)[3].1,
            "1"
        );
        assert_eq!(
            terminal::cells(row("Waiting dots"), rendered.width)[3].1,
            "?"
        );
        let recent_row = row("Dots thread");
        assert!(recent_row.text.contains("Dots · 2 min ago"));
        assert!(recent_row.text.contains("other"));
        let plain_row = row("Dots · unattributed");
        assert!(plain_row.text.contains("3 min ago"));
        assert!(!plain_row.text.contains("Dots · 3 min ago"));
        let all_text: String = rendered
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect();
        for hidden in [
            "Normal looking title",
            "Pinned unattributed",
            "Waiting unattributed",
        ] {
            assert!(!all_text.contains(hidden), "unexpected hidden row {hidden}");
        }

        app.switcher.search = Some((
            "dots".into(),
            Ok(vec![
                json!({
                    "id": "ses_dots_search",
                    "title": "Dots search match",
                    "origin": "dots-executor",
                    "location": {"directory": "/srv/repo"},
                    "time": {"updated": now - 60_000},
                }),
                json!({
                    "id": "ses_unattributed_search",
                    "title": "Dots unattributed search",
                    "origin": "dots-unattributed",
                    "location": {"directory": "/srv/repo"},
                    "time": {"updated": now - 60_000},
                }),
                json!({
                    "id": "ses_plain_titled",
                    "title": "Dots · unattributed",
                    "location": {"directory": "/srv/repo"},
                    "time": {"updated": now - 180_000},
                }),
            ]),
        ));
        let searched = options(&app, "dots", now);
        assert!(searched.iter().any(|opt| opt.title == "Dots search match"
            && opt.description.as_deref() == Some("Dots · 1 min ago")));
        assert!(searched.iter().any(|opt| opt.title == "Dots · unattributed"
            && opt.description.as_deref() == Some("3 min ago")));
        assert!(
            !searched
                .iter()
                .any(|opt| opt.title == "Dots unattributed search")
        );
    }

    #[test]
    fn root_resolution_keeps_dots_executor_and_excludes_dots_unattributed() {
        let store = std::collections::BTreeMap::from([
            (
                "ses_dots_root".to_owned(),
                json!({"id": "ses_dots_root", "title": "Dots thread", "origin": "dots-executor"}),
            ),
            (
                "ses_dots_child".to_owned(),
                json!({"id": "ses_dots_child", "parentID": "ses_dots_root"}),
            ),
            (
                "ses_unattributed_root".to_owned(),
                json!({"id": "ses_unattributed_root", "title": "Background", "origin": "dots-unattributed"}),
            ),
            (
                "ses_unattributed_child".to_owned(),
                json!({"id": "ses_unattributed_child", "parentID": "ses_unattributed_root"}),
            ),
            (
                "ses_plain_titled".to_owned(),
                json!({"id": "ses_plain_titled", "title": "Dots · unattributed"}),
            ),
        ]);
        let rt = compio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let load = |id: String| {
                let value = store.get(&id).cloned();
                async move { Ok(value) }
            };
            let dots_root = resolve_root("ses_dots_root", &[], load).await.unwrap();
            assert_eq!(
                dots_root.as_ref().and_then(|v| field(v, "id")),
                Some("ses_dots_root")
            );
            let dots_child = resolve_root("ses_dots_child", &[], load).await.unwrap();
            assert_eq!(
                dots_child.as_ref().and_then(|v| field(v, "id")),
                Some("ses_dots_root")
            );
            assert_eq!(
                resolve_root("ses_unattributed_root", &[], load).await,
                Ok(None)
            );
            assert_eq!(
                resolve_root("ses_unattributed_child", &[], load).await,
                Ok(None)
            );
            let plain = resolve_root("ses_plain_titled", &[], load).await.unwrap();
            assert_eq!(
                plain.as_ref().and_then(|v| field(v, "id")),
                Some("ses_plain_titled")
            );
        });
    }

    #[compio::test]
    async fn activity_coalesces_shared_ancestry_without_serializing_independent_chains() {
        let calls = std::cell::RefCell::new(std::collections::BTreeMap::<String, usize>::new());
        let (release, gate) = async_channel::bounded(1);
        let load = |id: String| {
            *calls.borrow_mut().entry(id.clone()).or_default() += 1;
            let gate = &gate;
            async move {
                Ok(Some(match id.as_str() {
                    "left" | "right" => json!({"id":id,"parentID":"root"}),
                    _ => {
                        gate.recv().await.unwrap();
                        json!({"id":id,"title":"Root"})
                    }
                }))
            }
        };
        let activity = resolve_activity(
            &[],
            Some(["left".into()].into_iter().collect()),
            Some(["right".into(), "left".into()].into_iter().collect()),
            Instant::now() + wire::READ_TIMEOUT,
            load,
        );
        let mut activity = std::pin::pin!(activity);
        assert!(futures_util::poll!(activity.as_mut()).is_pending());
        assert_eq!(calls.borrow().get("left"), Some(&1));
        assert_eq!(calls.borrow().get("right"), Some(&1));
        assert_eq!(calls.borrow().get("root"), Some(&1));
        release.try_send(()).unwrap();
        let (waiting, running) = activity.await;
        assert_eq!(field(&waiting.unwrap()[0], "id"), Some("root"));
        assert!(
            running
                .unwrap()
                .iter()
                .all(|root| field(root, "id") == Some("root"))
        );
    }

    #[compio::test]
    async fn activity_failure_preserves_rendered_group_and_updates_sibling() {
        let (waiting, running) = resolve_activity(
            &[],
            Some(["unavailable".into()].into_iter().collect()),
            Some(["new".into()].into_iter().collect()),
            Instant::now() + wire::READ_TIMEOUT,
            |id| async move {
                if id == "unavailable" {
                    Err(())
                } else {
                    Ok(Some(
                        json!({"id":id,"title":"New running","time":{"updated":2}}),
                    ))
                }
            },
        )
        .await;
        assert!(waiting.is_none());
        let roots = running.unwrap();
        let mut app = crate::browse::sample();
        app.list.clear();
        app.switcher.waiting.insert("old".into());
        app.switcher.roots =
            vec![json!({"id":"old","title":"Preserved waiting","time":{"updated":1}})];
        apply(
            &mut app,
            Outcome::Activity(Activity {
                roots,
                running: Some(["new".into()].into_iter().collect()),
                waiting: None,
                ..Default::default()
            }),
        );
        let panel = panel(&app, &Select::default(), (100, 40));
        let rendered = panel
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            rendered.contains(&crate::chrome::small_caps("Waiting for action"))
                && rendered.contains("Preserved waiting"),
            "{rendered}"
        );
        assert!(
            rendered.contains(&crate::chrome::small_caps("Running"))
                && rendered.contains("New running"),
            "{rendered}"
        );
    }

    #[test]
    fn switch_session_keeps_local_sessions_separate_from_cloud_dot_threads() {
        let now_secs = 1_796_400_620u64;
        let now_ms = now_secs * 1000;
        let payload = json!({
            "data": {
                "dotID": "dot_1",
                "rootThreadID": "thr_root",
                "threads": [
                    {
                        "threadID": "thr_smoke",
                        "kind": "task",
                        "name": "Fresh V native smoke test",
                        "status": "active",
                        "updatedAt": now_secs - 120
                    },
                    {
                        "threadID": "thr_root",
                        "kind": "root",
                        "status": "idle",
                        "updatedAt": now_secs - 300
                    }
                ],
                "tasks": []
            }
        });
        let parsed = parse_dot_threads(&payload);
        assert_eq!(parsed.len(), 2);

        let mut app = crate::browse::sample();
        app.transcript.clock = Some(now_ms);
        app.list = vec![json!({
            "id": "ses_local",
            "title": "Local work",
            "time": {"updated": now_ms - 60_000}
        })];
        apply(
            &mut app,
            Outcome::Activity(Activity {
                dot_threads: Some(parsed),
                ..Default::default()
            }),
        );

        let opts = options(&app, "", now_ms);
        assert_eq!(opts.len(), 1);
        assert_eq!(opts[0].title, "Local work");
        assert!(!opts.iter().any(|opt| opt.category == "Dot threads"));
        assert_eq!(chosen(&app, "", 0).as_deref(), Some("ses_local"));
    }

    #[test]
    fn session_library_tabs_change_the_visible_destination_without_opening_a_session() {
        for size in [(80, 24), (168, 48)] {
            let mut app = App::new(
                Location {
                    directory: std::env::temp_dir().to_string_lossy().into_owned(),
                    workspace_id: None,
                },
                crate::launch::Selection::Home,
            );
            open(&mut app);
            for (key, heading) in [
                (Key::Tab, "Archived sessions"),
                (Key::Tab, "Removed sessions"),
                (Key::BackTab, "Archived sessions"),
                (Key::BackTab, "Session library"),
            ] {
                assert!(matches!(super::key(&mut app, key, size), Next::None));
                let rows = crate::testing::grid(&crate::view::frame(&app, size)).rows();
                assert!(
                    rows[1].contains(heading),
                    "{size:?} {heading}: {:?}",
                    rows[1]
                );
                assert!(rows.iter().any(|line| line.contains("No sessions")));
                assert!(app.id.is_none());
            }
            assert!(matches!(key(&mut app, Key::Escape, size), Next::None));
            assert!(matches!(app.modal, Modal::None));
        }
    }

    #[test]
    fn lifecycle_pending_delete_survives_reopening_and_hides_all_stale_copies() {
        let mut app = crate::browse::sample();
        let row = json!({"id":"ses_named","title":"Named","time":{"updated":1,"pinned":2}});
        app.list = vec![row.clone()];
        app.switcher.pinned = vec![row.clone()];
        open(&mut app);
        let size = (100, 30);
        assert!(matches!(key(&mut app, Key::Ctrl('d'), size), Next::None));
        assert!(
            matches!(key(&mut app, Key::Ctrl('d'), size), Next::Op(Op::Delete(id)) if id=="ses_named")
        );
        open(&mut app);
        assert!(side_sessions(&app).is_empty());
        apply(
            &mut app,
            Outcome::Changed(Op::Delete("ses_named".into()), Ok(())),
        );
        reload(&mut app, vec![row.clone()]);
        app.switcher.search = Some(("Named".into(), Ok(vec![row])));
        assert!(sessions(&app, "Named").is_empty());
        assert!(side_sessions(&app).is_empty());
    }

    #[test]
    fn lifecycle_notices_are_ordered_per_session_and_preserve_the_removal_subtype() {
        let mut app = crate::browse::sample();
        let size = (168, 48);
        let rows = |removed| {
            vec![
                json!({"id":"ses_a","title":"RestoredTarget","time":{"updated":1}}),
                json!({"id":"ses_b","title":"MovedTarget","time":{"updated":1,"archived":4,"removed":removed}}),
            ]
        };
        reload(&mut app, rows(Value::Null));
        open(&mut app);
        let notice = |id: &str, kind: &str, seq: u64| json!({"type":kind,"data":{"sessionID":id},"durable":{"aggregateID":id,"seq":seq}});
        observe(&mut app, &notice("ses_a", "session.unarchived", 21));
        observe(&mut app, &notice("ses_b", "session.archived", 15));
        reload(&mut app, rows(json!(4)));
        observe(&mut app, &notice("ses_a", "session.archived", 19));
        observe(&mut app, &notice("ses_b", "session.unarchived", 12));
        let render = |app: &App| {
            crate::testing::grid(&crate::view::frame(app, size))
                .rows()
                .join("\n")
        };
        assert!(render(&app).contains("RestoredTarget"));
        assert!(!render(&app).contains("MovedTarget"));
        assert!(matches!(key(&mut app, Key::Tab, size), Next::None));
        assert!(!render(&app).contains("MovedTarget"));
        assert!(matches!(key(&mut app, Key::Tab, size), Next::None));
        assert!(render(&app).contains("MovedTarget"));
        observe(&mut app, &notice("ses_b", "session.unarchived", 18));
        assert!(!render(&app).contains("MovedTarget"));
        assert!(matches!(key(&mut app, Key::Tab, size), Next::None));
        assert!(render(&app).contains("MovedTarget"));
    }

    #[test]
    fn lifecycle_pinned_removal_is_restore_only_and_newer_restore_wins() {
        let mut app = crate::browse::sample();
        let row = json!({"id":"ses_named","title":"Named","time":{"updated":1,"pinned":2,"archived":3,"removed":3}});
        reload(&mut app, vec![row]);
        assert!(grouped(&app, "", 0).is_empty());
        assert!(grouped(&app, "", 1).is_empty());
        assert_eq!(grouped(&app, "", 2).len(), 1);
        observe(
            &mut app,
            &json!({"type":"session.unarchived","data":{"sessionID":"ses_named"}}),
        );
        apply(
            &mut app,
            Outcome::Changed(Op::RemoveWorkspace("ses_named".into()), Ok(())),
        );
        assert_eq!(side_sessions(&app).len(), 1);
    }

    #[test]
    fn confirming_delete_deduplicates_in_flight_and_removes_session_immediately() {
        let mut app = crate::browse::sample();
        app.list = vec![
            json!({"id": "ses_keep", "title": "Keep", "time": {"updated": 2}}),
            json!({"id": "ses_drop", "title": "Drop", "time": {"updated": 1}}),
        ];
        app.modal = Modal::Sessions(Select {
            selected: 1,
            ..Select::default()
        });
        let size = (100, 30);
        assert!(matches!(key(&mut app, Key::Ctrl('d'), size), Next::None));
        assert!(matches!(
            key(&mut app, Key::Ctrl('d'), size),
            Next::Op(Op::Delete(ref id)) if id == "ses_drop"
        ));
        assert_eq!(app.notice, "Deleting Session…");
        assert!(
            matches!(key(&mut app, Key::Ctrl('d'), size), Next::None),
            "in-flight delete must deduplicate repeat Ctrl+D presses"
        );
        assert!(apply(
            &mut app,
            Outcome::Changed(Op::Delete("ses_drop".into()), Ok(()))
        ));
        assert!(
            app.list
                .iter()
                .all(|item| field(item, "id") != Some("ses_drop")),
            "confirmed delete must remove the Session from the list immediately"
        );
    }

    #[test]
    fn session_description_distinguishes_removed_from_archived() {
        let archived = json!({
            "id": "ses_arch",
            "title": "Archived chat",
            "time": {"updated": 1, "archived": 2},
        });
        let removed = json!({
            "id": "ses_rem",
            "title": "Removed chat",
            "origin": "dots-executor",
            "time": {"updated": 1, "archived": 2, "removed": 3},
        });
        assert_eq!(
            session_description(&archived, "1 hr ago"),
            "Archived · 1 hr ago"
        );
        assert_eq!(
            session_description(&removed, "1 hr ago"),
            "Dots · Removed · 1 hr ago"
        );
        assert!(is_removed(&removed));
        assert!(!is_removed(&archived));
    }

    #[test]
    fn archive_dialog_supports_reversible_workspace_removal_distinct_from_archive_and_delete() {
        let mut app = crate::browse::sample();
        app.list = vec![
            json!({"id": "ses_active", "title": "Active chat", "time": {"updated": 2}}),
            json!({"id": "ses_removed", "title": "Removed chat", "time": {"updated": 1, "archived": 1, "removed": 1}}),
        ];
        app.modal = Modal::Sessions(Select {
            selected: 0,
            ..Select::default()
        });
        let size = (100, 30);
        assert!(matches!(key(&mut app, Key::Ctrl('a'), size), Next::None));
        let rendered = panel(&app, &Select::default(), size)
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("Archive or remove session"), "{rendered}");
        assert!(rendered.contains("Cancel"), "{rendered}");
        assert!(rendered.contains("Archive"), "{rendered}");
        assert!(rendered.contains("Remove from workspace"), "{rendered}");
        assert!(matches!(key(&mut app, Key::Tab, size), Next::None));
        assert!(matches!(
            key(&mut app, Key::Enter, size),
            Next::Op(Op::RemoveWorkspace(ref id)) if id == "ses_active"
        ));
        assert!(sessions(&app, "").is_empty());
        apply(
            &mut app,
            Outcome::Changed(
                Op::RemoveWorkspace("ses_active".into()),
                Err("store refused".into()),
            ),
        );
        assert!(matches!(key(&mut app, Key::Ctrl('a'), size), Next::None));
        assert!(matches!(key(&mut app, Key::BackTab, size), Next::None));
        assert!(matches!(key(&mut app, Key::Enter, size), Next::None));
        assert!(matches!(key(&mut app, Key::Ctrl('a'), size), Next::None));
        assert!(matches!(key(&mut app, Key::Down, size), Next::None));
        assert!(matches!(key(&mut app, Key::Up, size), Next::None));
        assert!(matches!(
            key(&mut app, Key::Enter, size),
            Next::Op(Op::Archive(ref id)) if id == "ses_active"
        ));

        let shown = archive_panel("Active chat", 1, size);
        let base_row = shown.y + shown.lines.len() - 3;
        let col = shown.x + 6;
        for (offset, expected) in [(0, 0_u8), (1, 1_u8), (2, 2_u8)] {
            app.switcher.archiving = Some(("ses_active".into(), "Active chat".into(), 1));
            assert_eq!(
                click(&mut app, size, (base_row + offset, col)),
                Some(Key::Enter)
            );
            assert_eq!(
                app.switcher.archiving.as_ref().map(|(_, _, c)| *c),
                Some(expected)
            );
        }

        app.switcher.archiving = None;
        app.switcher.tab = 2;
        app.modal = Modal::Sessions(Select::default());
        assert!(matches!(
            key(&mut app, Key::Ctrl('a'), size),
            Next::Op(Op::Unarchive(ref id)) if id == "ses_removed"
        ));
    }

    #[compio::test]
    async fn perform_sends_removed_true_only_for_workspace_removal() {
        let (client, mut peer) = crate::testing::peer().await;
        let location = Location {
            directory: "/srv/repo".into(),
            workspace_id: None,
        };
        let deadline = Duration::from_secs(2);

        let (archived, archive_call) = timeout(
            deadline,
            futures_util::future::join(
                perform(
                    &client,
                    &location,
                    Op::Archive("ses_arch".into()),
                    Vec::new(),
                ),
                peer.answer(json!({"data": {}})),
            ),
        )
        .await
        .expect("archive timed out");
        assert!(matches!(archived, Outcome::Changed(Op::Archive(_), Ok(()))));
        assert_eq!(
            archive_call,
            (
                "session.archive".to_owned(),
                json!({"params": {"sessionID": "ses_arch"}})
            )
        );

        let (removed, remove_call) = timeout(
            deadline,
            futures_util::future::join(
                perform(
                    &client,
                    &location,
                    Op::RemoveWorkspace("ses_rem".into()),
                    Vec::new(),
                ),
                peer.answer(json!({"data": {}})),
            ),
        )
        .await
        .expect("workspace removal timed out");
        assert!(matches!(
            removed,
            Outcome::Changed(Op::RemoveWorkspace(_), Ok(()))
        ));
        assert_eq!(
            remove_call,
            (
                "session.archive".to_owned(),
                json!({"params": {"sessionID": "ses_rem"}, "payload": {"removed": true}})
            )
        );

        let (restored, unarchive_call) = timeout(
            deadline,
            futures_util::future::join(
                perform(
                    &client,
                    &location,
                    Op::Unarchive("ses_rem".into()),
                    Vec::new(),
                ),
                peer.answer(json!({"data": {}})),
            ),
        )
        .await
        .expect("unarchive timed out");
        assert!(matches!(
            restored,
            Outcome::Changed(Op::Unarchive(_), Ok(()))
        ));
        assert_eq!(
            unarchive_call,
            (
                "session.unarchive".to_owned(),
                json!({"params": {"sessionID": "ses_rem"}})
            )
        );

        let (deleted, delete_call) = timeout(
            deadline,
            futures_util::future::join(
                perform(&client, &location, Op::Delete("ses_del".into()), Vec::new()),
                peer.answer(json!({"data": {}})),
            ),
        )
        .await
        .expect("delete timed out");
        assert!(matches!(deleted, Outcome::Changed(Op::Delete(_), Ok(()))));
        assert_eq!(delete_call.0, "session.remove");
        let command = delete_call.1["params"]["commandID"].as_str().unwrap();
        assert!((1..=128).contains(&command.encode_utf16().count()));
        assert_eq!(
            delete_call.1,
            json!({"params":{"sessionID":"ses_del","commandID":command}})
        );
    }
}

#[cfg(test)]
mod tab_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn library_tabs_separate_archived_sessions_and_manage_names_the_selected_one() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_a".into()),
        );
        app.list = vec![
            json!({"id":"ses_a","title":"Release planning","time":{"updated":1}}),
            json!({"id":"ses_b","title":"Old spike","time":{"updated":1,"archived":2}}),
        ];
        open(&mut app);
        let shown = |app: &App| {
            sessions(app, "")
                .iter()
                .map(|(session, _)| title(session).to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(shown(&app), ["Release planning"]);
        assert!(matches!(
            key(&mut app, Key::Ctrl('o'), (140, 42)),
            Next::Manage(id) if id == "ses_a"
        ));
        key(&mut app, Key::Tab, (140, 42));
        assert_eq!(shown(&app), ["Old spike"]);
        assert!(matches!(
            key(&mut app, Key::Ctrl('t'), (140, 42)),
            Next::New
        ));
    }
}

#[cfg(test)]
mod machine_tests {
    use super::*;

    #[test]
    fn the_session_library_says_it_lists_this_machine_only() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_a".into()),
        );
        open(&mut app);
        let shown = crate::view::frame(&app, (160, 42))
            .lines
            .iter()
            .map(|line| line.text.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(shown.contains("this machine only"), "{shown}");
    }
}

#[cfg(test)]
mod identity_tests {
    use super::*;
    use serde_json::json;

    fn library() -> App {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic/ycoding".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_00000000aaaa1111".into()),
        );
        app.remote_runtime = true;
        app.services.backend = Some("studio".into());
        let location = json!({"directory":"/synthetic/ycoding"});
        app.list = vec![
            json!({"id":"ses_00000000aaaa1111","title":"Release planning","location":location,"time":{"updated":3000}}),
            json!({"id":"ses_00000000bbbb2222","title":"Release planning","location":location,"time":{"updated":2000}}),
            json!({"id":"ses_00000000cccc3333","title":"Old spike","location":location,"time":{"updated":1,"archived":2}}),
        ];
        open(&mut app);
        app
    }

    fn shown(app: &App, size: (usize, usize)) -> Vec<String> {
        crate::view::frame(app, size)
            .lines
            .iter()
            .map(|line| line.text.clone())
            .collect()
    }

    fn rows<'a>(lines: &'a [String], title: &str) -> Vec<&'a String> {
        lines
            .iter()
            .filter(|line| line.contains(title) && line.contains("studio"))
            .collect()
    }

    #[test]
    fn filtering_keeps_the_global_pin_slot_and_does_not_select_the_preview() {
        let mut app = library();
        let size = (110, 50);
        app.list[0]["time"]["pinned"] = json!(12);
        app.list[1]["time"]["pinned"] = json!(20);
        app.list[1]["title"] = json!("Shipping build");
        for ch in "ship".chars() {
            key(&mut app, Key::Char(ch), size);
        }
        let rows = shown(&app, size);
        assert_eq!(rows[8].chars().nth(5), Some('2'), "{rows:#?}");
        assert!(rows[8].contains("Shipping build"));
        assert!(!rows.iter().any(|row| row.contains("Release planning")));
        assert!(matches!(
            key(&mut app, Key::Click { row: 8, col: 75 }, size),
            Next::None
        ));
        assert!(matches!(key(&mut app, Key::Enter, size), Next::Submit(0)));
        assert_eq!(
            chosen(&app, "ship", 0).as_deref(),
            Some("ses_00000000bbbb2222")
        );
    }

    #[test]
    fn a_wide_preview_tells_equal_titles_apart_by_session_project_and_machine() {
        let mut app = library();
        let first = shown(&app, (160, 42)).join("\n");
        for text in ["PROJECT", "ycoding", "MACHINE", "studio", "SESSION"] {
            assert!(first.contains(text), "{text}: {first}");
        }
        assert!(first.contains("…aaaa1111"), "{first}");
        key(&mut app, Key::Down, (160, 42));
        let second = shown(&app, (160, 42)).join("\n");
        assert!(second.contains("…bbbb2222"), "{second}");
    }

    #[test]
    fn a_narrow_row_keeps_title_state_and_machine() {
        let mut app = library();
        let recent = shown(&app, (80, 24));
        assert_eq!(rows(&recent, "Release planning").len(), 2, "{recent:#?}");
        key(&mut app, Key::Tab, (80, 24));
        let archived = shown(&app, (80, 24));
        let row = rows(&archived, "Old spike");
        assert_eq!(row.len(), 1, "{archived:#?}");
        assert!(row[0].contains("Archived"), "{}", row[0]);
    }

    #[test]
    fn pin_uses_the_visible_binding_and_the_selected_row_on_narrow_and_wide_screens() {
        for size in [(32, 24), (80, 24), (160, 48)] {
            for (letter, pinned) in [('f', false), ('g', true)] {
                let mut app = library();
                app.online = true;
                app.fresh = true;
                if pinned {
                    app.apply_settings(crate::settings::Settings::with(
                        json!({"keybinds":{"session_pin_toggle":"ctrl+g"}}),
                    ));
                    app.list[0]["time"]["pinned"] = json!(1);
                }
                let lines = shown(&app, size);
                let label = format!("ctrl+{letter} pin/unpin");
                let text = lines.join("\n");
                assert_eq!(text.matches("pin/unpin").count(), 1, "{text}");
                let (row, prefix) = lines
                    .iter()
                    .enumerate()
                    .find_map(|(y, line)| line.split_once(&label).map(|(before, _)| (y, before)))
                    .unwrap();
                let col = terminal::cell_width(prefix);
                for x in [col, col + label.len() - 1] {
                    assert_eq!(click(&mut app, size, (row, x)), Some(Key::Ctrl(letter)));
                }
                let actual = key(&mut app, Key::Ctrl(letter), size);
                let expected = "ses_00000000aaaa1111";
                assert!(match actual {
                    Next::Op(Op::Pin(id)) => !pinned && id == expected,
                    Next::Op(Op::Unpin(id)) => pinned && id == expected,
                    _ => false,
                });
            }
        }
    }

    #[test]
    fn a_row_without_room_leaves_manage_and_open_in_the_key_bar() {
        let app = library();
        let lines = shown(&app, (70, 24));
        assert!(
            rows(&lines, "Release")
                .iter()
                .all(|line| !line.contains("Manage")),
            "{lines:#?}"
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("ctrl+o Manage  enter Open")),
            "{lines:#?}"
        );
    }

    #[test]
    fn grok_route_label_uses_display_name_and_unconfirmed_delete_is_truthful() {
        assert_eq!(
            route_label(&json!({"providerID":"grok","id":"grok-4.7","variant":"medium"}))
                .as_deref(),
            Some("Grok 4.7 · medium")
        );
        let mut app = library();
        let target = "ses_00000000aaaa1111";
        let command = submit_test_op(&mut app, Op::Delete(target.into()), target);
        for _ in 0..5 {
            if let Some(pending) = app.switcher.changes.pending.get_mut(target) {
                pending.collecting = false;
                pending.next = Instant::now();
            }
            assert!(take_reconcile(&mut app, Instant::now()).is_some());
        }
        apply(
            &mut app,
            Outcome::Unconfirmed(Op::Delete(target.into()), command.clone()),
        );
        assert!(take_reconcile(&mut app, Instant::now()).is_none());
        assert_eq!(
            pending_status(&app),
            Some("Session change unconfirmed · reconnect to check")
        );
        assert!(
            options(&app, "", 4000).iter().all(|option| !option.current),
            "pending delete stays hidden from the active list"
        );
        disconnected(&mut app);
        assert_eq!(app.switcher.changes.pending[target].attempts, 0);
        assert!(apply(
            &mut app,
            Outcome::Settled(Op::Delete(target.into()), command, Err("denied".into())),
        ));
        assert!(app.switcher.changes.pending.is_empty());
        assert!(
            options(&app, "", 4000)
                .iter()
                .any(|option| option.title == "Release planning")
        );

        let archived = "ses_00000000bbbb2222";
        let archive_cmd = submit_test_op(&mut app, Op::Archive(archived.into()), archived);
        for _ in 0..5 {
            if let Some(pending) = app.switcher.changes.pending.get_mut(archived) {
                pending.collecting = false;
                pending.next = Instant::now();
            }
            assert!(take_reconcile(&mut app, Instant::now()).is_some());
        }
        apply(
            &mut app,
            Outcome::Unconfirmed(Op::Archive(archived.into()), archive_cmd),
        );
        app.switcher.tab = 1;
        assert!(
            options(&app, "", 4000)
                .iter()
                .any(|option| option.title == "Unconfirmed · reconnect to check")
        );
    }

    fn submit_test_op(app: &mut App, op: Op, id: &str) -> String {
        app.online = true;
        assert!(matches!(submit(app, op), Next::Op(_)));
        app.switcher.changes.pending[id].command.clone()
    }
}
