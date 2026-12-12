use super::{
    Result,
    command::{MAX_PAGES, MAX_SEQ, identifier, session_id, thread_id},
    error,
    family::{Cursors, cursor_values},
    native,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, DirBuilder, File, Metadata, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
};

mod hash {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../protocol/src/contract_hash.rs"
    ));
}

pub(super) const LEDGER: usize = 8192;
const BYTES: usize = 1024 * 1024;
pub(super) const REQUESTS: &[&str] = &[
    "permission",
    "guardrail",
    "question",
    "form",
    "review",
    "child-question",
];
const LIFECYCLE: &[&str] = &[
    "session.execution.started",
    "session.execution.succeeded",
    "session.execution.failed",
    "session.execution.interrupted",
    "session.work.completed",
];
const PARENT_REQUIREMENT: &str = "its directory must be owned by the current user and not writable by group or others; omit --state to use the default private state location, or select a file in a directory created with mkdir -m 700";

pub(super) fn failure(code: &str) -> io::Error {
    detail(code, None)
}
pub(super) fn detail(code: &str, detail: Option<&str>) -> io::Error {
    let message = match code {
        "state-lock-held" => {
            "Selected follow state is locked; inspect its existing writer before retrying"
        }
        "state-invalid" => {
            "Selected follow state is invalid or unsafe; inspect its shape, ownership and symlinks"
        }
        "state-conflict" => {
            "Selected follow state or writer lock was replaced or changed; inspect it before resuming"
        }
        "state-io-failed" => {
            "Follow state storage failed; verify private state ownership and available storage"
        }
        "epoch-mismatch" => {
            "Native source epoch differs from selected follow state; select a new state file"
        }
        "cursor-ahead" => {
            "Follow cursor is ahead of retained native history; select a new state file"
        }
        "budget-exhausted" => {
            "Follow size, family, reconnect or material dedup safety budget exhausted; inspect retained state"
        }
        "invalid-native-data" => {
            "Native follow response is invalid; verify the selected native endpoint"
        }
        "root-required" => "Follow requires a root Session",
        "output-failed" => {
            "Follow output failed; verify the output consumer before resuming selected state"
        }
        "delivery-failed" => {
            "Dot delivery failed; undelivered events stay in the follow state and resume on restart; verify Dots access and the --deliver threads"
        }
        "delivery-target-unavailable" => {
            "A --deliver thread is not listed by your Dot, or for dot your Dot reports no root conversation; run ycoding dots threads and select dot or a listed thread"
        }
        "delivery-targets-changed" => {
            "Delivery requires at least one --deliver target; retain targets with undelivered events until they are delivered"
        }
        _ => {
            "Native decision follow failed; verify server availability and private state ownership"
        }
    };
    error(if let Some(detail) = detail {
        format!("[{code}] {message}; {detail}")
    } else {
        format!("[{code}] {message}")
    })
}

pub(super) fn page_budget(operation: &str, pages: usize) -> io::Error {
    detail(
        "budget-exhausted",
        Some(&format!(
            "{operation} exceeds --max-pages {pages}; retain state and increase --max-pages up to {MAX_PAGES} before resuming"
        )),
    )
}

pub(super) fn digest(value: &str) -> String {
    hash::sha256(value.as_bytes())
        .into_iter()
        .map(|value| format!("{value:02x}"))
        .collect()
}

pub(super) fn base_key(value: &Value) -> String {
    let kind = value["requestKind"]
        .as_str()
        .or_else(|| value["kind"].as_str())
        .unwrap_or_default();
    format!(
        "{kind}\0{}\0{}",
        value["sessionID"].as_str().unwrap_or_default(),
        value["id"].as_str().unwrap_or_default()
    )
}
pub(super) fn request_key(value: &Value) -> String {
    let base = base_key(value);
    if value.get("fingerprint").is_none() && value.get("revision").is_none() {
        return base;
    }
    format!(
        "{base}\0{}\0{}",
        value["fingerprint"].as_str().unwrap_or_default(),
        value["revision"]
            .as_u64()
            .map(|v| v.to_string())
            .unwrap_or_default()
    )
}

pub(super) struct State {
    pub root: String,
    pub server: String,
    pub epoch: Option<String>,
    pub cursors: Cursors,
    pub pending: BTreeMap<String, Value>,
    pub seen: BTreeSet<String>,
    pub requests: Vec<String>,
    pub terminals: Vec<String>,
    pub ownership: Option<BTreeMap<String, Value>>,
    pub reconciliation: Value,
    pub delivery: Option<Value>,
}

impl State {
    fn empty(root: &str, server: &str) -> Self {
        Self {
            root: root.into(),
            server: server.into(),
            epoch: None,
            cursors: Cursors::new(),
            pending: BTreeMap::new(),
            seen: BTreeSet::new(),
            requests: Vec::new(),
            terminals: Vec::new(),
            ownership: None,
            reconciliation: json!({}),
            delivery: None,
        }
    }
    fn value(&self) -> Value {
        let mut value = json!({"version":1,"rootSessionID":self.root,"server":self.server,"cursors":cursor_values(&self.cursors),"pending":self.pending.values().collect::<Vec<_>>(),"seen":self.seen,"requestSeen":self.requests,"terminalSeen":self.terminals});
        if let Some(epoch) = &self.epoch {
            value["sourceEpoch"] = json!(epoch);
        }
        if let Some(ownership) = &self.ownership {
            value["ownership"] = json!(ownership.values().collect::<Vec<_>>());
        }
        if !self
            .reconciliation
            .as_object()
            .is_some_and(|object| object.is_empty())
        {
            value["reconciliation"] = self.reconciliation.clone();
        }
        if let Some(delivery) = &self.delivery {
            value["delivery"] = delivery.clone();
        }
        value
    }
    fn decode(value: Value, root: &str, server: &str) -> Result<Self> {
        let invalid = || failure("state-invalid");
        if !fields(
            &value,
            &[
                "version",
                "rootSessionID",
                "server",
                "sourceEpoch",
                "cursors",
                "pending",
                "seen",
                "requestSeen",
                "terminalSeen",
                "ownership",
                "reconciliation",
                "delivery",
            ],
        ) || value["version"] != 1
            || value["rootSessionID"] != root
            || !string_ok(&value, "server", hex)
            || !session_id(root)
            || !optional(&value, "sourceEpoch", |v| {
                v.as_str().is_some_and(identifier)
            })
        {
            return Err(invalid());
        }
        if value["server"] != server {
            return Err(detail(
                "state-invalid",
                Some(
                    "selected native endpoint does not match the saved server identity; retain the state and select its original endpoint",
                ),
            ));
        }
        let mut state = Self::empty(root, server);
        state.epoch = value["sourceEpoch"].as_str().map(str::to_owned);
        for cursor in bounded_list(&value, "cursors")? {
            if !fields(cursor, &["sessionID", "after"]) || !optional(cursor, "after", sequence) {
                return Err(invalid());
            }
            let id = cursor["sessionID"]
                .as_str()
                .filter(|id| session_id(id))
                .ok_or_else(invalid)?;
            if state
                .cursors
                .insert(id.into(), cursor["after"].as_u64())
                .is_some()
            {
                return Err(invalid());
            }
        }
        if state.epoch.is_some() && !state.cursors.contains_key(root) {
            return Err(invalid());
        }
        for request in bounded_list(&value, "pending")? {
            if !fields(
                request,
                &[
                    "kind",
                    "sessionID",
                    "id",
                    "fingerprint",
                    "revision",
                    "parentID",
                ],
            ) || !valid_request(request, "kind")
                || state
                    .pending
                    .insert(request_key(request), request.clone())
                    .is_some()
            {
                return Err(invalid());
            }
        }
        for field in ["seen", "requestSeen", "terminalSeen"] {
            let mut unique = BTreeSet::new();
            for item in bounded_list(&value, field)? {
                let key = item
                    .as_str()
                    .filter(|key| valid_key(key, field))
                    .ok_or_else(invalid)?;
                if !unique.insert(key) {
                    return Err(invalid());
                }
                match field {
                    "seen" => {
                        state.seen.insert(key.into());
                    }
                    "requestSeen" => state.requests.push(key.into()),
                    _ => state.terminals.push(key.into()),
                }
            }
        }
        if state.epoch.is_none()
            && !(state.cursors.is_empty()
                && state.pending.is_empty()
                && state.seen.is_empty()
                && state.requests.is_empty()
                && state.terminals.is_empty())
        {
            return Err(invalid());
        }
        if let Some(ownership) = value.get("ownership") {
            let mut members = BTreeMap::new();
            for item in ownership
                .as_array()
                .filter(|items| items.len() <= LEDGER)
                .ok_or_else(invalid)?
            {
                if !fields(
                    item,
                    &["groupID", "sessionID", "ownerSessionID", "revision"],
                ) || !string_ok(item, "groupID", identifier)
                    || !string_ok(item, "sessionID", identifier)
                    || !optional(item, "ownerSessionID", |v| {
                        v.as_str().is_some_and(identifier)
                    })
                    || !sequence(&item["revision"])
                    || members.insert(owner_key(item), item.clone()).is_some()
                {
                    return Err(invalid());
                }
            }
            state.ownership = Some(members);
        }
        if let Some(data) = value.get("reconciliation") {
            if !fields(data, &["idle", "recovery", "interruption", "activity"])
                || !data.as_object().is_some_and(|fields| {
                    fields.iter().all(|(name, value)| {
                        if name == "activity" {
                            sequence(value)
                        } else {
                            value.as_str().is_some_and(hex)
                        }
                    })
                })
            {
                return Err(invalid());
            }
            state.reconciliation = data.clone();
        }
        if let Some(delivery) = value.get("delivery") {
            validate_delivery(delivery)?;
            state.delivery = Some(delivery.clone());
        }
        Ok(state)
    }
}

pub(super) fn owner_key(item: &Value) -> String {
    format!(
        "{}\0{}",
        item["groupID"].as_str().unwrap_or_default(),
        item["sessionID"].as_str().unwrap_or_default()
    )
}
pub(super) fn remember(ledger: &mut Vec<String>, key: String) -> Result<bool> {
    if ledger.contains(&key) {
        return Ok(false);
    }
    if ledger.len() >= LEDGER {
        return Err(failure("budget-exhausted"));
    }
    ledger.push(key);
    Ok(true)
}
fn hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
fn sequence(value: &Value) -> bool {
    value.as_u64().is_some_and(|seq| seq <= MAX_SEQ)
}
fn number_key(value: &str) -> bool {
    value
        .parse::<u64>()
        .is_ok_and(|value_num| value_num <= MAX_SEQ && value_num.to_string() == value)
}
fn string_ok(value: &Value, name: &str, verify: impl FnOnce(&str) -> bool) -> bool {
    value[name].as_str().is_some_and(verify)
}
fn optional(value: &Value, name: &str, verify: impl FnOnce(&Value) -> bool) -> bool {
    value.get(name).is_none_or(verify)
}
fn fields(value: &Value, allowed: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|fields| fields.keys().all(|key| allowed.contains(&key.as_str())))
}
fn bounded_list<'a>(value: &'a Value, field: &str) -> Result<&'a [Value]> {
    value[field]
        .as_array()
        .filter(|list| list.len() <= LEDGER)
        .map(Vec::as_slice)
        .ok_or_else(|| failure("state-invalid"))
}

fn valid_request(value: &Value, kind: &str) -> bool {
    string_ok(value, kind, |kind| REQUESTS.contains(&kind))
        && string_ok(value, "sessionID", session_id)
        && string_ok(value, "id", identifier)
        && optional(value, "parentID", |value| {
            value.as_str().is_some_and(identifier)
        })
        && optional(value, "revision", sequence)
        && optional(value, "fingerprint", |value| {
            value.as_str().is_some_and(hex)
        })
}
fn valid_key(key: &str, ledger: &str) -> bool {
    let parts: Vec<_> = key.split('\0').collect();
    if ledger == "seen" {
        return parts.len() == 3
            && session_id(parts[0])
            && identifier(parts[1])
            && number_key(parts[2]);
    }
    if !matches!(parts.len(), 3 | 5) {
        return false;
    }
    let kind = if ledger == "requestSeen" {
        parts[0]
            .strip_prefix("project-escalation:")
            .unwrap_or(parts[0])
    } else {
        parts[0]
    };
    REQUESTS.contains(&kind)
        && session_id(parts[1])
        && identifier(parts[2])
        && (parts.len() == 3
            || ((parts[3].is_empty() || hex(parts[3]))
                && (parts[4].is_empty() || number_key(parts[4]))))
}
fn valid_event(event: &Value) -> bool {
    if !fields(
        event,
        &[
            "sessionID",
            "id",
            "type",
            "seq",
            "requestKind",
            "parentID",
            "fingerprint",
            "revision",
            "escalated",
            "ownerSessionID",
            "removed",
            "snapshot",
            "members",
            "reason",
            "evidence",
        ],
    ) || !string_ok(event, "id", identifier)
    {
        return false;
    }
    let omit = |names: &[&str]| names.iter().all(|name| event.get(name).is_none());
    let ty = event["type"].as_str();
    if ty == Some("watch.reconciliation") {
        return string_ok(event, "sessionID", session_id)
            && string_ok(event, "reason", |v| {
                v.len() <= 64
                    && v.starts_with(|c: char| c.is_ascii_lowercase())
                    && v.bytes().all(|c| c.is_ascii_lowercase() || c == b'-')
            })
            && string_ok(event, "evidence", |v| {
                v.encode_utf16().count() <= 2000 && super::text::line(v) == v
            })
            && omit(&[
                "seq",
                "requestKind",
                "parentID",
                "fingerprint",
                "revision",
                "escalated",
                "ownerSessionID",
                "removed",
                "snapshot",
                "members",
            ]);
    }
    if !omit(&["reason", "evidence"]) {
        return false;
    }
    if event.get("snapshot").is_some() {
        let mut ids = BTreeSet::new();
        return event["snapshot"] == true
            && string_ok(event, "sessionID", session_id)
            && sequence(&event["revision"])
            && omit(&[
                "type",
                "seq",
                "requestKind",
                "parentID",
                "fingerprint",
                "escalated",
                "ownerSessionID",
                "removed",
            ])
            && bounded_list(event, "members").is_ok_and(|members| {
                !members.is_empty()
                    && members.iter().all(|member| {
                        fields(member, &["sessionID", "ownerSessionID"])
                            && string_ok(member, "sessionID", |id| {
                                identifier(id) && ids.insert(id.to_owned())
                            })
                            && optional(member, "ownerSessionID", |v| {
                                v.as_str().is_some_and(identifier)
                            })
                    })
            });
    }
    if !omit(&["members"]) {
        return false;
    }
    if matches!(ty, Some("owner-changed" | "owner-released")) {
        return string_ok(event, "sessionID", identifier)
            && sequence(&event["revision"])
            && optional(event, "ownerSessionID", |v| {
                v.as_str().is_some_and(identifier)
            })
            && optional(event, "removed", |v| v == true)
            && omit(&["seq", "requestKind", "parentID", "fingerprint", "escalated"]);
    }
    if !string_ok(event, "sessionID", session_id) || !omit(&["ownerSessionID", "removed"]) {
        return false;
    }
    if let Some(ty) = ty {
        return LIFECYCLE.contains(&ty)
            && sequence(&event["seq"])
            && omit(&[
                "requestKind",
                "parentID",
                "fingerprint",
                "revision",
                "escalated",
            ]);
    }
    omit(&["type", "seq"])
        && valid_request(event, "requestKind")
        && optional(event, "escalated", |v| v == true)
}
fn validate_delivery(value: &Value) -> Result<()> {
    let invalid = || failure("state-invalid");
    if !fields(value, &["announced", "targets"]) {
        return Err(invalid());
    }
    let mut announced = BTreeSet::new();
    for item in bounded_list(value, "announced")? {
        if !item.as_str().is_some_and(|item| {
            item.split('\0').count() == 3
                && valid_key(item, "requestSeen")
                && announced.insert(item)
        }) {
            return Err(invalid());
        }
    }
    let mut names = BTreeSet::new();
    let targets = value["targets"]
        .as_array()
        .filter(|targets| (1..=8).contains(&targets.len()))
        .ok_or_else(invalid)?;
    for target in targets {
        if !fields(target, &["target", "outbox", "inflight"])
            || !string_ok(target, "target", |name| {
                thread_id(name) && names.insert(name.to_owned())
            })
            || !bounded_list(target, "outbox")?.iter().all(valid_event)
        {
            return Err(invalid());
        }
        if let Some(batch) = target.get("inflight") {
            let name = target["target"].as_str().ok_or_else(invalid)?;
            if !fields(batch, &["threadID", "clientMessageID", "events"])
                || !string_ok(batch, "threadID", |id| {
                    thread_id(id)
                        && if name == "dot" {
                            id != "dot"
                        } else {
                            id == name
                        }
                })
                || !string_ok(batch, "clientMessageID", uuid)
                || !batch["events"].as_array().is_some_and(|events| {
                    (1..=20).contains(&events.len()) && events.iter().all(valid_event)
                })
            {
                return Err(invalid());
            }
        }
    }
    Ok(())
}
fn uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, b)| match index {
            8 | 13 | 18 | 23 => b == b'-',
            14 => b == b'8',
            19 => b"89ab".contains(&b),
            _ => b.is_ascii_hexdigit() && !b.is_ascii_uppercase(),
        })
}

pub(super) fn default_path(server: &str, root: &str) -> Result<PathBuf> {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|path| path.join("ycoding"))
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".ycoding/data")))
        .ok_or_else(|| failure("state-io-failed"))?;
    Ok(data
        .join("tasks/decision-follow")
        .join(server)
        .join(format!("{root}.json")))
}

pub(super) struct Store {
    target: PathBuf,
    parent: PathBuf,
    lock_path: PathBuf,
    lock: File,
    identity: Option<(u64, u64)>,
    uid: u32,
}
impl Store {
    pub fn open(filename: &Path, root: &str, server: &str) -> Result<(Self, State)> {
        let target = absolute(filename).map_err(|_| failure("state-io-failed"))?;
        let parent = target
            .parent()
            .ok_or_else(|| failure("state-invalid"))?
            .to_owned();
        let uid = unsafe { libc::getuid() };
        let mut ancestor = parent.as_path();
        loop {
            match ancestor.canonicalize() {
                Ok(canonical) if canonical != ancestor => {
                    let suffix = target
                        .strip_prefix(ancestor)
                        .map_err(|_| failure("state-invalid"))?;
                    let candidate = canonical.join(suffix);
                    let safe =
                        candidate
                            .parent()
                            .is_some_and(|parent| match parent.symlink_metadata() {
                                Ok(meta) => private_dir(&meta, uid),
                                Err(error) => error.kind() == io::ErrorKind::NotFound,
                            });
                    let message = if safe {
                        format!("use canonical --state {}", json!(candidate))
                    } else {
                        PARENT_REQUIREMENT.into()
                    };
                    return Err(detail("state-invalid", Some(&message)));
                }
                Ok(_) => break,
                Err(failure) if failure.kind() == io::ErrorKind::NotFound => {
                    ancestor = ancestor
                        .parent()
                        .ok_or_else(|| self::failure("state-invalid"))?
                }
                Err(_) => return Err(failure("state-io-failed")),
            }
        }
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&parent)
            .map_err(|_| failure("state-io-failed"))?;
        if parent.canonicalize().ok().as_ref() != Some(&parent) {
            return Err(failure("state-conflict"));
        }
        if !parent
            .symlink_metadata()
            .is_ok_and(|meta| private_dir(&meta, uid))
        {
            return Err(detail("state-invalid", Some(PARENT_REQUIREMENT)));
        }
        let lock_path = suffixed(&target, ".lock");
        let lock = create_private(&lock_path).map_err(|error| {
            failure(if error.kind() == io::ErrorKind::AlreadyExists {
                "state-lock-held"
            } else {
                "state-io-failed"
            })
        })?;
        let mut store = Self {
            target,
            parent,
            lock_path,
            lock,
            identity: None,
            uid,
        };
        writeln!(store.lock, "{}", std::process::id()).map_err(|_| failure("state-io-failed"))?;
        let state = match store.target.symlink_metadata() {
            Ok(before) => {
                if !private_file(&before, uid) || before.len() > BYTES as u64 {
                    return Err(failure("state-invalid"));
                }
                let file = OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                    .open(&store.target)
                    .map_err(|_| failure("state-invalid"))?;
                let stat = file.metadata().map_err(|_| failure("state-invalid"))?;
                if !private_file(&stat, uid)
                    || identity(&before) != identity(&stat)
                    || stat.len() > BYTES as u64
                {
                    return Err(failure("state-invalid"));
                }
                let mut data = Vec::new();
                (&file)
                    .take((BYTES + 1) as u64)
                    .read_to_end(&mut data)
                    .map_err(|_| failure("state-invalid"))?;
                if data.len() > BYTES
                    || file.metadata().ok().map(|meta| meta.len()) != Some(data.len() as u64)
                {
                    return Err(failure("state-invalid"));
                }
                store.identity = Some(identity(&stat));
                State::decode(
                    serde_json::from_slice(&data).map_err(|_| failure("state-invalid"))?,
                    root,
                    server,
                )?
            }
            Err(failure) if failure.kind() == io::ErrorKind::NotFound => State::empty(root, server),
            Err(_) => return Err(failure("state-invalid")),
        };
        Ok((store, state))
    }

    pub fn save(&mut self, state: &State) -> Result<()> {
        let value = state.value();
        let mut data = serde_json::to_vec(&value).map_err(|_| failure("state-io-failed"))?;
        data.push(b'\n');
        if data.len() > BYTES {
            return Err(failure("budget-exhausted"));
        }
        State::decode(value, &state.root, &state.server)?;
        self.verify()?;
        let suffix = crate::launch::random_hex().map_err(|_| failure("state-io-failed"))?;
        let temporary = suffixed(&self.target, &format!(".{suffix}.tmp"));
        let mut file = create_private(&temporary).map_err(|_| failure("state-io-failed"))?;
        let result = (|| {
            file.write_all(&data)
                .and_then(|()| file.sync_all())
                .map_err(|_| failure("state-io-failed"))?;
            let owned = identity(&file.metadata().map_err(|_| failure("state-io-failed"))?);
            self.verify()?;
            fs::rename(&temporary, &self.target).map_err(|_| failure("state-io-failed"))?;
            self.identity = Some(owned);
            Ok(())
        })();
        if result.is_err()
            && file
                .metadata()
                .ok()
                .zip(temporary.symlink_metadata().ok())
                .is_some_and(|(owned, current)| identity(&owned) == identity(&current))
        {
            let _ = fs::remove_file(&temporary);
        }
        result
    }

    fn verify(&self) -> Result<()> {
        if self.parent.canonicalize().ok().as_ref() != Some(&self.parent)
            || !self
                .parent
                .symlink_metadata()
                .is_ok_and(|meta| private_dir(&meta, self.uid))
            || !self.owns_lock()
        {
            return Err(failure("state-conflict"));
        }
        let current = match self.target.symlink_metadata() {
            Ok(meta) if private_file(&meta, self.uid) => Some(identity(&meta)),
            Err(failure) if failure.kind() == io::ErrorKind::NotFound => None,
            _ => return Err(failure("state-conflict")),
        };
        if self.identity != current {
            return Err(failure("state-conflict"));
        }
        Ok(())
    }
    fn owns_lock(&self) -> bool {
        self.lock
            .metadata()
            .ok()
            .zip(self.lock_path.symlink_metadata().ok())
            .is_some_and(|(owned, current)| {
                private_file(&current, self.uid) && identity(&owned) == identity(&current)
            })
    }
}
impl Drop for Store {
    fn drop(&mut self) {
        if self.owns_lock() {
            let _ = fs::remove_file(&self.lock_path);
        }
    }
}

fn absolute(path: &Path) -> io::Result<PathBuf> {
    let mut result = PathBuf::new();
    for component in std::path::absolute(path)?.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            component => result.push(component.as_os_str()),
        }
    }
    Ok(result)
}
fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let mut path = path.as_os_str().to_os_string();
    path.push(suffix);
    path.into()
}
fn private_dir(meta: &Metadata, uid: u32) -> bool {
    meta.is_dir() && meta.uid() == uid && meta.mode() & 0o022 == 0
}
fn private_file(meta: &Metadata, uid: u32) -> bool {
    meta.is_file() && meta.uid() == uid && meta.mode() & 0o077 == 0 && meta.nlink() == 1
}
fn identity(meta: &Metadata) -> (u64, u64) {
    (meta.dev(), meta.ino())
}
fn create_private(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

pub(super) fn safe_error(failure_value: io::Error) -> io::Error {
    if native::source(&failure_value).is_none() && failure_value.to_string().starts_with('[') {
        failure_value
    } else {
        failure("observer-failed")
    }
}
