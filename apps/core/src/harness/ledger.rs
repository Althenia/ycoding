use super::{Error, restore, signal};
use crate::resources::{
    memory::{
        experience as stored,
        format::sha256,
        okf::{self, Parsed},
    },
    recall::event::{
        Assignment, Delivery, Event, Exclusion, Lesson, LessonScope, NormalizedError, PER_EVENT,
        Reason, Transport,
    },
    staging,
};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};

pub const CAPACITY: usize = 900;
pub const OBSERVATION_MS: i64 = 24 * 60 * 60 * 1000;
const IDLE_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const OPEN_LIMIT: usize = 1_000;
const ATTEMPT_LIMIT: usize = 32;
const EVIDENCE_LIMIT: usize = 64;
const TOMBSTONE_WORDS: usize = 4_096;
const WITHHELD_IN: u32 = 5;
const BOOK: &str = "lessons.json";
const TRIALS: &str = "trials-v2.json";
const LOCK: &str = "lessons.lock";
const ARCHIVE: &str = "archived.jsonl";
const OLD: &str = "experience";
const OLD_ARCHIVE: &str = "experience-archive";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    #[default]
    Candidate,
    Active,
    Retired,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Arm {
    pub matches: u64,
    pub returned: u64,
}

impl Arm {
    pub fn rate(self) -> Option<f64> {
        (self.matches > 0).then_some(self.returned as f64 / self.matches as f64)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    pub id: String,
    pub cue: String,
    pub lesson: String,
    pub tool: Option<String>,
    pub error: Option<String>,
    pub path: Option<String>,
    pub state: State,
    pub seen: u64,
    pub last_session: String,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub sources: BTreeSet<String>,
    pub used_ms: i64,
    pub ineffective: bool,
    pub delivered: Arm,
    pub withheld: Arm,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Open {
    session: String,
    lesson: String,
    withheld: bool,
    returned: bool,
    tool: Option<String>,
    error: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Book {
    imported: bool,
    salt: String,
    lessons: Vec<Entry>,
    open: Vec<Open>,
    archived: u64,
    delivered: Arm,
    withheld: Arm,
    reflections: u64,
    reflection_chars: u64,
    saved_ms: Option<i64>,
    last_error: Option<String>,
    trials_started: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending_archive: Option<Archive>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Archive {
    offset: u64,
    entries: Vec<Entry>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrialCounts {
    pub families: u64,
    pub assignments: u64,
    pub confirmed: u64,
    pub delivered: u64,
    pub pending: u64,
    pub attempted: u64,
    pub rejected: u64,
    pub aborted: u64,
    pub superseded: u64,
    pub ambiguous: u64,
    pub retried: u64,
    pub unknown: u64,
    pub timed_out: u64,
    pub evicted: u64,
    pub recurring: u64,
    pub path_failures: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comparison {
    pub offered: TrialCounts,
    pub withheld: TrialCounts,
    pub excluded: u64,
    pub eligible: u64,
    pub overlap: u64,
    pub as_of_ms: Option<i64>,
    pub incomplete: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Attempt {
    dispatched: bool,
    retried: bool,
    outcome: Option<Transport>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Trial {
    lesson: String,
    revision: String,
    reason: Reason,
    trigger: String,
    attempts: BTreeMap<String, Attempt>,
    returned: bool,
    incomplete: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Family {
    assigned_ms: i64,
    withheld: bool,
    trials: BTreeMap<String, Trial>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Trials {
    version: u8,
    scope: String,
    families: BTreeMap<String, Family>,
    evicted: Comparison,
    retired: Vec<u64>,
    exclusions: BTreeMap<String, Exclusion>,
    updated_ms: Option<i64>,
    incomplete: bool,
}

impl Attempt {
    fn apply(&mut self, next: Transport) -> bool {
        use Transport::*;
        if self.outcome == Some(next) {
            return true;
        }
        match next {
            Retried => self.retried = true,
            Dispatched if self.outcome.is_none() || self.dispatched => self.dispatched = true,
            Ambiguous | Confirmed
                if self.dispatched && matches!(self.outcome, None | Some(Ambiguous)) =>
            {
                self.outcome = Some(next)
            }
            Rejected if self.outcome.is_none() => self.outcome = Some(next),
            Aborted | Superseded if !self.dispatched && self.outcome.is_none() => {
                self.outcome = Some(next)
            }
            _ => return false,
        }
        true
    }
}

impl Trial {
    fn confirmed(&self) -> bool {
        self.attempts
            .values()
            .any(|attempt| attempt.dispatched && attempt.outcome == Some(Transport::Confirmed))
    }
}

impl Family {
    fn open(&self, now: i64) -> bool {
        (0..OBSERVATION_MS).contains(&now.saturating_sub(self.assigned_ms))
    }

    fn count<'a>(
        &self,
        totals: &mut Comparison,
        trials: impl Iterator<Item = &'a Trial>,
        now: i64,
        evicted: bool,
    ) {
        totals.overlap += u64::from(self.trials.len() > 1);
        let arm = if self.withheld {
            &mut totals.withheld
        } else {
            &mut totals.offered
        };
        arm.families += 1;
        let mut attempted = false;
        let mut confirmed = false;
        let mut retried = false;
        let mut rejected = false;
        let mut ambiguous = false;
        let mut aborted = false;
        let mut superseded = false;
        let mut pending = false;
        let mut unknown = false;
        let mut recurring = false;
        let mut path_failures = false;
        let mut missing_follow_up = false;
        for trial in trials {
            totals.eligible += 1;
            arm.assignments += 1;
            missing_follow_up |= !trial.returned;
            confirmed |= trial.confirmed();
            pending |= trial.attempts.is_empty();
            unknown |= trial.incomplete;
            recurring |= trial.returned && trial.reason == Reason::ToolError;
            path_failures |= trial.returned && trial.reason == Reason::Path;
            for attempt in trial.attempts.values() {
                attempted |= attempt.dispatched;
                retried |= attempt.retried;
                rejected |= attempt.outcome == Some(Transport::Rejected);
                ambiguous |= attempt.outcome == Some(Transport::Ambiguous);
                aborted |= attempt.outcome == Some(Transport::Aborted);
                superseded |= attempt.outcome == Some(Transport::Superseded);
                pending |= attempt.outcome.is_none();
                unknown |= attempt.dispatched && attempt.outcome.is_none();
            }
        }
        let expired = now.saturating_sub(self.assigned_ms) >= OBSERVATION_MS;
        let timed_out = expired && (missing_follow_up || pending);
        unknown |= evicted || ambiguous || timed_out || now < self.assigned_ms;
        arm.confirmed += u64::from(confirmed);
        arm.delivered += u64::from(confirmed && !self.withheld);
        arm.pending += u64::from(pending && !expired && !evicted);
        arm.attempted += u64::from(attempted);
        arm.rejected += u64::from(rejected);
        arm.aborted += u64::from(aborted);
        arm.superseded += u64::from(superseded);
        arm.ambiguous += u64::from(ambiguous);
        arm.retried += u64::from(retried);
        arm.unknown += u64::from(unknown);
        arm.timed_out += u64::from(timed_out);
        arm.evicted += u64::from(evicted);
        arm.recurring += u64::from(recurring);
        arm.path_failures += u64::from(path_failures);
        totals.incomplete |= unknown || pending || !expired || !confirmed;
    }
}

impl Trials {
    fn comparison(&self, now: i64) -> Comparison {
        let mut totals = self.evicted.clone();
        totals.as_of_ms = self.updated_ms;
        totals.excluded += self.exclusions.len() as u64;
        totals.incomplete |= self.incomplete;
        for family in self.families.values() {
            family.count(&mut totals, family.trials.values(), now, false);
        }
        totals
    }

    fn tombstone(key: &str) -> impl Iterator<Item = (usize, u64)> + '_ {
        key.as_bytes()
            .as_chunks::<8>()
            .0
            .iter()
            .take(4)
            .filter_map(|chunk| {
                let value =
                    u32::from_str_radix(std::str::from_utf8(chunk).ok()?, 16).ok()? as usize;
                Some((value / 64 % TOMBSTONE_WORDS, 1u64 << (value % 64)))
            })
    }

    fn evicted(&self, key: &str) -> bool {
        !self.families.contains_key(key)
            && !self.retired.is_empty()
            && Self::tombstone(key).all(|(word, mask)| self.retired[word] & mask != 0)
    }

    fn bound(&mut self, keep: &str, now: i64) -> Result<(), Error> {
        let mut count = self
            .families
            .values()
            .map(|f| f.trials.len())
            .sum::<usize>();
        while count > OPEN_LIMIT {
            let key = self
                .families
                .iter()
                .filter(|(key, _)| key.as_str() != keep)
                .min_by_key(|(_, f)| f.assigned_ms)
                .map(|(id, _)| id.clone())
                .ok_or_else(|| Error::Conflict("family trial limit reached".into()))?;
            let Some(family) = self.families.remove(&key) else {
                break;
            };
            count -= family.trials.len();
            family.count(&mut self.evicted, family.trials.values(), now, true);
            self.retired.resize(TOMBSTONE_WORDS, 0);
            for (word, mask) in Self::tombstone(&key) {
                self.retired[word] |= mask;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Draft {
    pub cue: String,
    pub lesson: String,
    pub tool: Option<String>,
    pub error: Option<NormalizedError>,
    pub path: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub candidate: usize,
    pub active: usize,
    pub retired: usize,
    pub archived: u64,
    pub delivered: Arm,
    pub withheld: Arm,
    pub reflections: u64,
    pub reflection_chars: u64,
    pub saved_ms: Option<i64>,
    pub last_error: Option<String>,
    pub waiting: usize,
    pub measured: Vec<Entry>,
    pub comparison: Comparison,
    pub unkeyed: usize,
}

impl Status {
    pub fn stored(&self) -> usize {
        self.candidate + self.active + self.retired
    }

    pub fn claim(&self) -> String {
        "no claim: insufficient evidence of verified outcomes, rework and comparable costs".into()
    }
}

impl Status {
    pub fn report(&self, now_ms: i64) -> String {
        let limit = if self.stored() > CAPACITY {
            format!("over the {CAPACITY} limit; the lowest ranked are archived at the next save")
        } else {
            format!("limit {CAPACITY}")
        };
        let mut lines = vec![
            format!(
                "lessons: {} active, {} candidate, {} retired ({} stored, {limit}), {} archived",
                self.active,
                self.candidate,
                self.retired,
                self.stored(),
                self.archived
            ),
            self.claim(),
            format!(
                "24 h follow-up: {} eligible lesson assignments, {} exclusions, {} families with overlapping lessons; {} without a usable cue",
                self.comparison.eligible,
                self.comparison.excluded,
                self.comparison.overlap,
                self.unkeyed
            ),
            family_report("offered", self.comparison.offered),
            family_report("withheld", self.comparison.withheld),
            format!("legacy delivered: {}", measured(self.delivered)),
            format!("legacy withheld: {}", measured(self.withheld)),
            format!(
                "cost: {} reflection requests, about {} tokens sent; priced usage is listed under harness-reflect",
                self.reflections,
                self.reflection_chars.div_ceil(4)
            ),
            format!(
                "last save: {}",
                self.saved_ms.map_or_else(
                    || "never".to_owned(),
                    |saved| format!(
                        "{} minutes ago",
                        now_ms.saturating_sub(saved).max(0) / 60_000
                    )
                )
            ),
            format!(
                "last error: {}",
                self.last_error
                    .as_ref()
                    .map_or("none", |_| "reflection failed")
            ),
        ];
        if self.waiting > 0 {
            lines.push(format!(
                "waiting: {} earlier lesson files are imported when this repository next opens",
                self.waiting
            ));
        }
        if self.comparison.incomplete {
            lines.push("Incomplete follow-up: missing outcomes are not successes.".into());
        }
        if self.waiting > 0
            || self.unkeyed > 0
            || self.delivered.matches > 0
            || self.withheld.matches > 0
        {
            lines.push("Legacy rule (not used): no claim before 30 matches in each group. Counts alone never establish benefit.".into());
        }
        lines.join("\n")
    }
}

fn family_report(label: &str, counts: TrialCounts) -> String {
    format!(
        "{label}: {} families, {} assignments, {} attempted, {} confirmed, {} delivered, {} pending, {} aborted, {} superseded, {} rejected, {} ambiguous, {} retried, {} unknown, {} timed out, {} evicted, {} recurring tool errors, {} path failures",
        counts.families,
        counts.assignments,
        counts.attempted,
        counts.confirmed,
        counts.delivered,
        counts.pending,
        counts.aborted,
        counts.superseded,
        counts.rejected,
        counts.ambiguous,
        counts.retried,
        counts.unknown,
        counts.timed_out,
        counts.evicted,
        counts.recurring,
        counts.path_failures
    )
}

fn measured(arm: Arm) -> String {
    let rate = arm
        .rate()
        .map_or_else(String::new, |rate| format!(" ({:.0}%)", rate * 100.0));
    format!(
        "{} matches, failure came back after {}{rate}",
        arm.matches, arm.returned
    )
}

pub fn repositories(data: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(data.join("repositories")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut found = Vec::new();
    for entry in entries {
        let directory = entry?.path().join("harness");
        if directory.is_dir() {
            found.push(directory);
        }
    }
    found.sort();
    Ok(found)
}

type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;
type Draw = Arc<dyn Fn(&str, &str) -> bool + Send + Sync>;

#[derive(Debug, Default, Eq, PartialEq)]
pub struct Restored {
    pub restored: usize,
    pub kept: Vec<PathBuf>,
    pub missed: Vec<(PathBuf, String)>,
}

#[derive(Clone)]
pub struct Ledger {
    directory: PathBuf,
    clock: Clock,
    draw: Option<Draw>,
    cache: Arc<Mutex<Option<Arc<Index>>>>,
    trials_cache: Arc<Mutex<Option<TrialIndex>>>,
}

fn unavailable(error: impl std::fmt::Display) -> Error {
    Error::Unavailable(error.to_string())
}

#[derive(PartialEq, Eq)]
struct Stamp {
    modified: SystemTime,
    size: u64,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl Stamp {
    fn read(path: &Path) -> Result<Option<Self>, Error> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let info = match fs::symlink_metadata(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            other => other.map_err(unavailable)?,
        };
        if !info.is_file() {
            return Err(Error::Invalid("invalid lesson file".into()));
        }
        Ok(Some(Self {
            modified: info.modified().map_err(unavailable)?,
            size: info.len(),
            #[cfg(unix)]
            identity: (info.dev(), info.ino(), info.ctime(), info.ctime_nsec()),
        }))
    }
}

struct Index {
    stamp: Option<Stamp>,
    book: Book,
    ids: BTreeMap<String, usize>,
    errors: BTreeMap<(String, String), Vec<usize>>,
    paths: BTreeMap<String, Vec<usize>>,
}

struct TrialIndex {
    stamp: Stamp,
    data: Arc<Trials>,
}

impl Index {
    fn build(stamp: Option<Stamp>, book: Book) -> Result<Self, Error> {
        let mut index = Self {
            stamp,
            book,
            ids: BTreeMap::new(),
            errors: BTreeMap::new(),
            paths: BTreeMap::new(),
        };
        for (at, entry) in index.book.lessons.iter().enumerate() {
            if entry.id.is_empty() || index.ids.insert(entry.id.clone(), at).is_some() {
                return Err(Error::Invalid(
                    "duplicate or missing lesson identity".into(),
                ));
            }
            if entry.state != State::Active || entry.ineffective || !entry.keyed() {
                continue;
            }
            if let (Some(tool), Some(error)) = (&entry.tool, &entry.error) {
                index
                    .errors
                    .entry((tool.clone(), error.clone()))
                    .or_default()
                    .push(at);
            } else if let Some(path) = &entry.path {
                index.paths.entry(path.clone()).or_default().push(at);
            }
        }
        Ok(index)
    }

    fn matches(&self, event: &Event) -> BTreeSet<usize> {
        let mut hits = BTreeSet::new();
        if let Some(failure) = &event.failure
            && let Some(indices) = self
                .errors
                .get(&(event.tool.clone(), failure.error.as_str().to_owned()))
        {
            hits.extend(indices);
        }
        for path in &event.paths {
            if let Some(indices) = self.paths.get(path) {
                hits.extend(indices);
            }
        }
        hits
    }

    fn entry(&self, id: &str) -> Option<&Entry> {
        self.book.lessons.get(*self.ids.get(id)?)
    }
}

impl Entry {
    fn keyed(&self) -> bool {
        !self.cue.trim().is_empty()
            && !self.lesson.trim().is_empty()
            && match &self.error {
                Some(error) => {
                    !error.is_empty()
                        && self
                            .tool
                            .as_ref()
                            .is_some_and(|tool| !tool.trim().is_empty())
                }
                None => self.path.as_deref().is_some_and(signal::usable_path),
            }
    }

    fn active(&self, family: &str, now: i64) -> bool {
        self.state == State::Active
            && !self.ineffective
            && !self.sources.contains(family)
            && self.keyed()
            && now.saturating_sub(self.used_ms) <= IDLE_MS
    }

    fn lesson(&self, withheld: bool) -> Lesson {
        Lesson {
            id: self.id.clone(),
            revision: revision(self),
            title: self.cue.clone(),
            text: self.lesson.clone(),
            tool: self.tool.clone(),
            error: self.error.as_deref().map(NormalizedError::from_stored),
            path: self.path.clone(),
            withheld,
        }
    }
}

fn replace(directory: &Path, name: &str, value: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec(value)?;
    let mut stage = staging::Stage::create(directory, staging::CATALOG)?;
    let result = stage
        .file
        .write_all(&bytes)
        .and_then(|()| stage.file.sync_all())
        .and_then(|()| fs::rename(&stage.path, directory.join(name)));
    if let Err(error) = result {
        let _ = fs::remove_file(stage.path);
        return Err(error);
    }
    #[cfg(unix)]
    fs::File::open(directory)?.sync_all()?;
    Ok(())
}

impl Ledger {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
            clock: Arc::new(|| chrono::Utc::now().timestamp_millis()),
            draw: None,
            cache: Arc::default(),
            trials_cache: Arc::default(),
        }
    }

    pub fn with_clock(mut self, clock: impl Fn() -> i64 + Send + Sync + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }

    pub fn with_draw(mut self, draw: impl Fn(&str, &str) -> bool + Send + Sync + 'static) -> Self {
        self.draw = Some(Arc::new(draw));
        self
    }

    pub(super) fn repository(&self) -> Option<&str> {
        let parent = self.directory.parent()?;
        let repository = parent.file_name()?.to_str()?;
        let digest = repository.strip_prefix("repo_")?;
        (self.directory.file_name()? == "harness"
            && parent.parent()?.file_name()? == "repositories"
            && digest.len() == 64
            && digest
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
        .then_some(repository)
    }

    pub(super) fn family(&self, scope: LessonScope<'_>, event: Option<&Event>) -> Option<String> {
        let family = scope.family.as_lossless().as_str()?;
        let session = scope.session.as_lossless().as_str()?;
        (self.repository()? == scope.repository
            && !family.is_empty()
            && !session.is_empty()
            && event.is_none_or(|event| {
                &event.session == scope.session && !event.agent.is_empty() && !event.call.is_empty()
            }))
        .then(|| family.to_owned())
    }

    fn index(&self) -> Result<Arc<Index>, Error> {
        let path = self.directory.join(BOOK);
        let stamp = Stamp::read(&path)?;
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| unavailable("lesson index unavailable"))?;
        if let Some(previous) = cache.as_ref().filter(|index| index.stamp == stamp) {
            return Ok(previous.clone());
        }
        let book = if stamp.is_some() {
            let bytes = fs::read(&path).map_err(unavailable)?;
            if stamp != Stamp::read(&path)? {
                return Err(Error::Conflict("lesson book changed while reading".into()));
            }
            serde_json::from_slice(&bytes)
                .map_err(|_| Error::Invalid("damaged lesson book".into()))?
        } else {
            Book::default()
        };
        let index = Arc::new(Index::build(stamp, book)?);
        *cache = Some(index.clone());
        Ok(index)
    }

    fn read(&self) -> Result<Book, Error> {
        Ok(self.index()?.book.clone())
    }

    fn lock(&self) -> Result<fs::File, Error> {
        fs::create_dir_all(&self.directory).map_err(unavailable)?;
        let lock = fs::File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.directory.join(LOCK))
            .map_err(unavailable)?;
        lock.lock().map_err(unavailable)?;
        Ok(lock)
    }

    fn finish_archive(&self, book: &mut Book) -> Result<(), Error> {
        let Some(pending) = book.pending_archive.take() else {
            return Ok(());
        };
        let mut rows = Vec::new();
        for entry in pending.entries {
            serde_json::to_writer(&mut rows, &entry).map_err(unavailable)?;
            rows.push(b'\n');
        }
        let path = self.directory.join(ARCHIVE);
        let len = Stamp::read(&path)?.map_or(0, |stamp| stamp.size);
        if len < pending.offset || len - pending.offset > rows.len() as u64 {
            return Err(Error::Conflict("archived lessons changed".into()));
        }
        let mut archive = fs::File::options()
            .read(true)
            .append(true)
            .create(true)
            .open(path)
            .map_err(unavailable)?;
        archive
            .seek(SeekFrom::Start(pending.offset))
            .map_err(unavailable)?;
        let mut written = vec![0; (len - pending.offset) as usize];
        archive.read_exact(&mut written).map_err(unavailable)?;
        if !rows.starts_with(&written) {
            return Err(Error::Conflict("archived lesson prefix changed".into()));
        }
        archive
            .write_all(&rows[written.len()..])
            .map_err(unavailable)?;
        archive.sync_all().map_err(unavailable)?;
        replace(&self.directory, BOOK, book).map_err(unavailable)
    }

    fn update<T>(
        &self,
        change: impl FnOnce(&mut Book, i64) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let _lock = self.lock()?;
        let mut book = self.read()?;
        self.finish_archive(&mut book)?;
        let now = (self.clock)();
        if book.salt.is_empty() {
            book.salt = crate::platform::identifier("salt-").map_err(unavailable)?;
        }
        expire(&mut book, now);
        let value = change(&mut book, now)?;
        replace(&self.directory, BOOK, &book).map_err(unavailable)?;
        self.finish_archive(&mut book)?;
        Ok(value)
    }

    fn owner(&self, book: &Book, family: &str) -> String {
        sha256(format!(
            "{}\0{}\0family\0{family}",
            book.salt,
            self.repository().unwrap_or_default()
        ))
    }

    fn withhold(&self, family: &str) -> bool {
        if let Some(draw) = &self.draw {
            return draw(family, "family-v2");
        }
        u32::from_str_radix(&family[..8], 16).is_ok_and(|value| value % WITHHELD_IN == 0)
    }

    pub fn record(&self, session: &str, draft: &Draft) -> Result<String, Error> {
        let error = draft.error.as_ref().map(|error| error.as_str().to_owned());
        let cue = line(&draft.cue, 240);
        let lesson = line(&draft.lesson, 600);
        let path = draft
            .path
            .as_deref()
            .filter(|path| signal::usable_path(path))
            .map(str::to_owned);
        if session.trim().is_empty() || cue.is_empty() || lesson.is_empty() {
            return Err(Error::Invalid(
                "a lesson needs a source, cue and text".into(),
            ));
        }
        self.update(|book, now| {
            let source = self.owner(book, session);
            let trials = self.trials(book)?;
            if trials.families.contains_key(&source) || trials.evicted(&source) {
                return Err(Error::Denied(
                    "evaluation families cannot teach lessons".into(),
                ));
            }
            if let Some(entry) = book.lessons.iter_mut().find(|entry| {
                if error.is_some() {
                    entry.error == error && entry.tool == draft.tool
                } else {
                    entry.error.is_none() && entry.path == path && entry.cue == cue
                }
            }) {
                if entry.sources.contains(&source)
                    || entry.last_session == session
                    || entry.last_session == source
                {
                    return Ok(entry.id.clone());
                }
                if entry.sources.len() < EVIDENCE_LIMIT {
                    entry.sources.insert(source.clone());
                    entry.seen = entry.seen.saturating_add(1);
                    entry.last_session = source;
                    entry.used_ms = now;
                    book.saved_ms = Some(now);
                }
                return Ok(entry.id.clone());
            }
            self.make_room(book)?;
            let id = sha256(format!("{source}\n{now}\n{cue}\n{}", book.archived))[..16].to_owned();
            book.saved_ms = Some(now);
            book.lessons.push(Entry {
                id: id.clone(),
                cue,
                lesson,
                tool: draft.tool.clone(),
                error,
                path,
                last_session: source.clone(),
                sources: BTreeSet::from([source]),
                seen: 1,
                used_ms: now,
                ..Entry::default()
            });
            Ok(id)
        })
    }

    fn make_room(&self, book: &mut Book) -> Result<(), Error> {
        if book.lessons.len() < CAPACITY {
            return Ok(());
        }
        book.lessons.sort_by_key(|entry| {
            let rank = match entry.state {
                State::Active => 2,
                State::Candidate => 1,
                State::Retired => 0,
            };
            Reverse((rank, entry.seen, entry.used_ms))
        });
        let offset = Stamp::read(&self.directory.join(ARCHIVE))?.map_or(0, |stamp| stamp.size);
        let entries = book.lessons.split_off(CAPACITY - 1);
        book.archived = book.archived.saturating_add(entries.len() as u64);
        book.pending_archive = Some(Archive { offset, entries });
        Ok(())
    }

    pub fn offer(&self, event: &Event) -> Result<Vec<Lesson>, Error> {
        let Some(session) = event.session.as_lossless().as_str() else {
            return Ok(Vec::new());
        };
        self.candidates(session, event)
    }

    pub(super) fn candidates(&self, family: &str, event: &Event) -> Result<Vec<Lesson>, Error> {
        let index = self.index()?;
        let hits = index.matches(event);
        if hits.is_empty()
            || index.book.salt.is_empty()
            || index.book.open.iter().any(|old| {
                old.session == family
                    || event.session.as_lossless().as_str() == Some(old.session.as_str())
            })
        {
            return Ok(Vec::new());
        }
        let owner = self.owner(&index.book, family);
        let now = (self.clock)();
        let mut choices = Vec::new();
        for at in hits {
            let entry = &index.book.lessons[at];
            if !entry.active(&owner, now) {
                continue;
            }
            let lesson = entry.lesson(false);
            if let Some(hit) = lesson.matches(event) {
                choices.push((
                    Reverse((
                        hit.reason == Reason::ToolError,
                        hit.same_path,
                        entry.seen,
                        entry.used_ms,
                    )),
                    lesson,
                ));
            }
        }
        choices.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.id.cmp(&b.1.id)));
        if event.failure.is_some() && !choices.is_empty() {
            self.observe(&owner, event, &index)?;
        }
        Ok(choices.into_iter().map(|(_, lesson)| lesson).collect())
    }

    pub fn delivered(&self, _: &Event, deliveries: &[Delivery]) -> Result<(), Error> {
        if deliveries.is_empty() {
            return Ok(());
        }
        Err(Error::Denied(
            "selection is not evidence of transport".into(),
        ))
    }

    fn trials(&self, book: &Book) -> Result<Arc<Trials>, Error> {
        let path = self.directory.join(TRIALS);
        let scope = self.owner(book, "trials-v2");
        let Some(stamp) = Stamp::read(&path)? else {
            if book.trials_started {
                return Err(Error::Invalid("missing lesson trials".into()));
            }
            return Ok(Arc::new(Trials {
                version: 2,
                scope,
                families: BTreeMap::new(),
                evicted: Comparison::default(),
                retired: Vec::new(),
                exclusions: BTreeMap::new(),
                updated_ms: None,
                incomplete: false,
            }));
        };
        let mut cache = self
            .trials_cache
            .lock()
            .map_err(|_| unavailable("lesson trial index unavailable"))?;
        if let Some(previous) = cache
            .as_ref()
            .filter(|previous| previous.stamp == stamp && previous.data.scope == scope)
        {
            return Ok(previous.data.clone());
        }
        if stamp.size > 16 * 1024 * 1024 {
            return Err(Error::Invalid("lesson trials over size limit".into()));
        }
        let bytes = fs::read(&path).map_err(unavailable)?;
        if Stamp::read(&path)?.as_ref() != Some(&stamp) {
            return Err(Error::Conflict(
                "lesson trials changed while reading".into(),
            ));
        }
        let trials: Trials = serde_json::from_slice(&bytes)
            .map_err(|_| Error::Invalid("damaged lesson trials".into()))?;
        if trials.version != 2
            || trials.scope != scope
            || book.salt.is_empty()
            || !matches!(trials.retired.len(), 0 | TOMBSTONE_WORDS)
            || trials.exclusions.len() > OPEN_LIMIT
            || trials
                .families
                .values()
                .map(|family| family.trials.len())
                .sum::<usize>()
                > OPEN_LIMIT
            || trials.families.iter().any(|(owner, family)| {
                !digest(owner)
                    || family.trials.is_empty()
                    || family.withheld != self.withhold(owner)
                    || family.trials.iter().any(|(key, trial)| {
                        !digest(&trial.lesson)
                            || !digest(&trial.trigger)
                            || !digest(&trial.revision)
                            || trial_key(owner, &trial.lesson, &trial.revision) != *key
                            || trial.attempts.len() > ATTEMPT_LIMIT
                            || trial.attempts.iter().any(|(attempt, row)| {
                                !digest(attempt)
                                    || matches!(
                                        row.outcome,
                                        Some(Transport::Retried | Transport::Dispatched)
                                    )
                                    || !row.dispatched
                                        && matches!(
                                            row.outcome,
                                            Some(Transport::Confirmed | Transport::Ambiguous)
                                        )
                            })
                    })
            })
        {
            return Err(Error::Invalid("inconsistent lesson trials".into()));
        }
        let data = Arc::new(trials);
        *cache = Some(TrialIndex {
            stamp,
            data: data.clone(),
        });
        Ok(data)
    }

    fn save_trials(&self, trials: &mut Trials, now: i64) -> Result<(), Error> {
        let index = self.index()?;
        if trials.scope != self.owner(&index.book, "trials-v2") {
            return Err(Error::Conflict("lesson scope changed".into()));
        }
        trials.updated_ms = Some(now);
        replace(&self.directory, TRIALS, trials).map_err(unavailable)?;
        if !index.book.trials_started {
            let mut book = index.book.clone();
            book.trials_started = true;
            replace(&self.directory, BOOK, &book).map_err(unavailable)?;
        }
        Ok(())
    }

    pub(crate) fn usage_key(&self, data: &Path) -> Option<&str> {
        let key = self.repository()?;
        (self.directory == data.join("repositories").join(key).join("harness")).then_some(key)
    }

    pub(crate) fn accumulate_since(
        &self,
        since: i64,
        totals: &mut Comparison,
    ) -> Result<(), Error> {
        let index = self.index()?;
        let trials = self.trials(&index.book)?;
        let now = (self.clock)();
        let mut included = false;
        for family in trials
            .families
            .values()
            .filter(|f| f.assigned_ms >= since && f.assigned_ms <= now)
        {
            family.count(totals, family.trials.values(), now, false);
            included = true;
        }
        if included {
            totals.as_of_ms = totals.as_of_ms.max(trials.updated_ms);
            totals.incomplete |=
                trials.incomplete || trials.evicted.eligible != 0 || !trials.exclusions.is_empty();
        }
        Ok(())
    }

    pub fn comparison(&self) -> Result<Comparison, Error> {
        let index = self.index()?;
        Ok(self.trials(&index.book)?.comparison((self.clock)()))
    }

    pub fn lesson_comparison(&self, id: &str, version: &str) -> Result<Option<Comparison>, Error> {
        let index = self.index()?;
        let trials = self.trials(&index.book)?;
        let lesson = lesson_key(&index.book.salt, id);
        let now = (self.clock)();
        let mut totals = Comparison {
            as_of_ms: trials.updated_ms,
            incomplete: trials.incomplete || trials.evicted.eligible > 0,
            ..Comparison::default()
        };
        for family in trials.families.values() {
            if let Some(trial) = family
                .trials
                .values()
                .find(|trial| trial.lesson == lesson && trial.revision == version)
            {
                family.count(&mut totals, std::iter::once(trial), now, false);
            }
        }
        Ok((totals.eligible > 0).then_some(totals))
    }

    pub(super) fn can_learn(&self, family: &str) -> Result<bool, Error> {
        let index = self.index()?;
        let owner = self.owner(&index.book, family);
        let trials = self.trials(&index.book)?;
        Ok(!trials.families.contains_key(&owner) && !trials.evicted(&owner))
    }

    pub(super) fn excluded(
        &self,
        family: &str,
        event: &Event,
        reason: Exclusion,
    ) -> Result<(), Error> {
        let _lock = self.lock()?;
        let index = self.index()?;
        if index.book.salt.is_empty() {
            return Ok(());
        }
        let owner = self.owner(&index.book, family);
        let mut trials = self.trials(&index.book)?;
        let key = sha256(format!("{}\0{reason:?}", event_key(&owner, event)));
        if trials.exclusions.contains_key(&key) {
            return Ok(());
        }
        let trials = Arc::make_mut(&mut trials);
        if trials.exclusions.len() == OPEN_LIMIT {
            if trials.incomplete {
                return Ok(());
            }
            trials.incomplete = true;
        } else {
            trials.exclusions.insert(key, reason);
        }
        self.save_trials(trials, (self.clock)())
    }

    pub(super) fn select(
        &self,
        family: &str,
        event: &Event,
        fitting: &[Delivery],
    ) -> Result<Vec<Assignment>, Error> {
        if fitting.is_empty() || fitting.len() > PER_EVENT {
            return Ok(Vec::new());
        }
        let _lock = self.lock()?;
        let index = self.index()?;
        let book = &index.book;
        if book.salt.is_empty() {
            return Ok(Vec::new());
        }
        let owner = self.owner(book, family);
        let now = (self.clock)();
        let mut ids = BTreeSet::new();
        for delivery in fitting {
            let Some(entry) = index.entry(&delivery.id) else {
                return Ok(Vec::new());
            };
            if delivery.withheld
                || !ids.insert(&delivery.id)
                || !entry.active(&owner, now)
                || revision(entry) != delivery.revision
                || entry.lesson(false).matches(event).map(|hit| hit.reason) != Some(delivery.reason)
            {
                return Ok(Vec::new());
            }
        }
        let mut trials = self.trials(book)?;
        if trials.evicted(&owner) {
            return Ok(Vec::new());
        }
        let trials = Arc::make_mut(&mut trials);
        let group = trials
            .families
            .entry(owner.clone())
            .or_insert_with(|| Family {
                assigned_ms: now,
                withheld: self.withhold(&owner),
                trials: BTreeMap::new(),
            });
        if !group.open(now) {
            return Ok(Vec::new());
        }
        let mut assigned = Vec::with_capacity(fitting.len());
        let mut changed = false;
        for delivery in fitting {
            let lesson = lesson_key(&book.salt, &delivery.id);
            let key = trial_key(&owner, &lesson, &delivery.revision);
            if group
                .trials
                .values()
                .any(|row| row.lesson == lesson && row.revision != delivery.revision)
            {
                return Ok(Vec::new());
            }
            group.trials.entry(key.clone()).or_insert_with(|| {
                changed = true;
                Trial {
                    lesson,
                    revision: delivery.revision.clone(),
                    reason: delivery.reason,
                    trigger: event_key(&owner, event),
                    attempts: BTreeMap::new(),
                    returned: false,
                    incomplete: false,
                }
            });
            assigned.push(Assignment {
                id: delivery.id.clone(),
                revision: delivery.revision.clone(),
                withheld: group.withheld,
                trial: key,
            });
        }
        if changed {
            trials.bound(&owner, now)?;
            self.save_trials(trials, now)?;
        }
        Ok(assigned)
    }

    pub(super) fn replay(
        &self,
        family: &str,
        id: &str,
        version: &str,
    ) -> Result<Option<(Lesson, Assignment)>, Error> {
        let index = self.index()?;
        let Some(entry) = index.entry(id) else {
            return Ok(None);
        };
        let owner = self.owner(&index.book, family);
        let now = (self.clock)();
        if !entry.active(&owner, now) || revision(entry) != version {
            return Ok(None);
        }
        let trials = self.trials(&index.book)?;
        let key = trial_key(&owner, &lesson_key(&index.book.salt, id), version);
        let Some(group) = trials.families.get(&owner) else {
            return Ok(None);
        };
        let Some(trial) = group.trials.get(&key) else {
            return Ok(None);
        };
        if !group.open(now) || trial.incomplete {
            return Ok(None);
        }
        let assignment = Assignment {
            id: id.into(),
            revision: version.into(),
            withheld: group.withheld,
            trial: key,
        };
        Ok(Some((entry.lesson(group.withheld), assignment)))
    }

    pub(super) fn transport(
        &self,
        assignments: &[Assignment],
        attempt: &str,
        stage: Transport,
    ) -> Result<bool, Error> {
        if assignments.is_empty()
            || assignments.len() > CAPACITY
            || attempt.trim().is_empty()
            || attempt.len() > 1024
        {
            return Ok(false);
        }
        let _lock = self.lock()?;
        let index = self.index()?;
        let mut trials = self.trials(&index.book)?;
        let now = (self.clock)();
        let trials = Arc::make_mut(&mut trials);
        let Some((owner, group)) = trials
            .families
            .iter_mut()
            .find(|(_, group)| group.trials.contains_key(&assignments[0].trial))
        else {
            return Ok(false);
        };
        let key = sha256(format!("{owner}\0attempt\0{attempt}"));
        let mut changed = false;
        let mut accepted = true;
        for assignment in assignments {
            if group.withheld != assignment.withheld
                || trial_key(
                    owner,
                    &lesson_key(&index.book.salt, &assignment.id),
                    &assignment.revision,
                ) != assignment.trial
            {
                return Ok(false);
            }
            if stage == Transport::Dispatched
                && (!group.open(now)
                    || !index.entry(&assignment.id).is_some_and(|entry| {
                        entry.active(owner, now) && revision(entry) == assignment.revision
                    }))
            {
                return Ok(false);
            }
            let Some(trial) = group.trials.get_mut(&assignment.trial) else {
                return Ok(false);
            };
            if trial.attempts.len() == ATTEMPT_LIMIT && !trial.attempts.contains_key(&key) {
                trial.incomplete = true;
                changed = true;
                accepted = false;
                continue;
            }
            let row = trial.attempts.entry(key.clone()).or_default();
            let old = row.clone();
            if !row.apply(stage) {
                return Ok(false);
            }
            changed |= *row != old;
        }
        if changed {
            self.save_trials(trials, now)?;
        }
        Ok(accepted)
    }

    fn observe(&self, owner: &str, event: &Event, index: &Index) -> Result<(), Error> {
        let trials = self.trials(&index.book)?;
        if !trials.families.contains_key(owner) {
            return Ok(());
        }
        let _lock = self.lock()?;
        let index = self.index()?;
        let mut trials = self.trials(&index.book)?;
        let trials = Arc::make_mut(&mut trials);
        let now = (self.clock)();
        let Some(family) = trials
            .families
            .get_mut(owner)
            .filter(|family| family.open(now))
        else {
            return Ok(());
        };
        let call = event_key(owner, event);
        let mut changed = false;
        for at in index.matches(event) {
            let entry = &index.book.lessons[at];
            let key = trial_key(
                owner,
                &lesson_key(&index.book.salt, &entry.id),
                &revision(entry),
            );
            let Some(trial) = family.trials.get_mut(&key) else {
                continue;
            };
            if !trial.returned
                && trial.trigger != call
                && trial
                    .attempts
                    .values()
                    .any(|attempt| attempt.outcome.is_some())
                && entry
                    .lesson(false)
                    .matches(event)
                    .is_some_and(|hit| hit.reason == trial.reason)
            {
                trial.returned = true;
                changed = true;
            }
        }
        if changed {
            self.save_trials(trials, now)?;
        }
        Ok(())
    }

    pub fn requested(&self, chars: u64) -> Result<(), Error> {
        self.update(|book, _| {
            book.reflections += 1;
            book.reflection_chars += chars;
            Ok(())
        })
    }

    pub fn failed(&self, error: &str) -> Result<(), Error> {
        self.update(|book, _| {
            book.last_error = Some(line(error, 300));
            Ok(())
        })
    }

    pub fn lessons(&self) -> Result<Vec<Entry>, Error> {
        let mut book = self.read()?;
        expire(&mut book, (self.clock)());
        Ok(book.lessons)
    }

    pub fn status(&self) -> Result<Status, Error> {
        let mut book = self.read()?;
        expire(&mut book, (self.clock)());
        let count = |state| {
            book.lessons
                .iter()
                .filter(|entry| entry.state == state)
                .count()
        };
        let waiting = if book.imported {
            0
        } else {
            old_lessons(&self.directory.join(OLD))
                .map_err(unavailable)?
                .len()
        };
        Ok(Status {
            comparison: self.trials(&book)?.comparison((self.clock)()),
            unkeyed: book.lessons.iter().filter(|entry| !entry.keyed()).count(),
            candidate: count(State::Candidate),
            active: count(State::Active),
            retired: count(State::Retired),
            archived: book.archived,
            delivered: book.delivered,
            withheld: book.withheld,
            reflections: book.reflections,
            reflection_chars: book.reflection_chars,
            saved_ms: book.saved_ms,
            last_error: book.last_error,
            waiting,
            measured: book
                .lessons
                .into_iter()
                .filter(|entry| entry.delivered.matches + entry.withheld.matches > 0)
                .collect(),
        })
    }

    pub fn import(&self) -> Result<usize, Error> {
        let old = self.directory.join(OLD);
        let archive = self.directory.join(OLD_ARCHIVE);
        if self.read()?.imported || (!old.is_dir() && !archive.is_dir()) {
            return Ok(0);
        }
        self.update(|book, now| {
            if book.imported {
                return Ok(0);
            }
            if old.is_dir() && !archive.exists() {
                fs::rename(&old, &archive).map_err(unavailable)?;
            }
            let files = old_lessons(&archive).map_err(unavailable)?;
            let mut ids: BTreeSet<_> = book.lessons.iter().map(|entry| entry.id.clone()).collect();
            for file in &files {
                let stem = file
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let (mut id, mut copy) = (stem.clone(), 1);
                while !ids.insert(id.clone()) {
                    copy += 1;
                    id = format!("{stem}-{copy}");
                }
                let content = fs::read_to_string(file).unwrap_or_default();
                let (cue, lesson) = match okf::parse(&content) {
                    Parsed::Concept(doc) => (
                        doc.yaml[stored::CUE].as_str().map(str::to_owned),
                        doc.yaml[stored::LESSON].as_str().map(str::to_owned),
                    ),
                    _ => (None, None),
                };
                book.lessons.push(Entry {
                    id,
                    cue: cue.unwrap_or(stem),
                    lesson: lesson.unwrap_or_default(),
                    seen: 1,
                    used_ms: now,
                    ..Entry::default()
                });
            }
            book.imported = true;
            Ok(files.len())
        })
    }

    pub fn restore(&self) -> Result<Restored, Error> {
        let outcome = restore::copy_missing(&self.directory, OLD_ARCHIVE, OLD, &mut |_| None)
            .map_err(unavailable)?;
        let mut kept: BTreeSet<_> = outcome
            .kept
            .into_iter()
            .filter(|(file, _)| lesson_file(file))
            .map(|(_, present)| present)
            .collect();
        kept.extend(outcome.strays);
        Ok(Restored {
            restored: outcome
                .placed
                .iter()
                .filter(|file| lesson_file(file))
                .count(),
            kept: kept.into_iter().collect(),
            missed: outcome.missed,
        })
    }
}

fn event_key(family: &str, event: &Event) -> String {
    sha256(format!(
        "{family}\0{}\0{}",
        event.session.as_lossless().as_str().unwrap_or_default(),
        event.call
    ))
}

fn lesson_key(salt: &str, id: &str) -> String {
    sha256(format!("{salt}\0lesson\0{id}"))
}

fn trial_key(family: &str, lesson: &str, revision: &str) -> String {
    sha256(format!("{family}\0{lesson}\0{revision}"))
}

fn expire(book: &mut Book, now: i64) {
    for entry in &mut book.lessons {
        if now.saturating_sub(entry.used_ms) > IDLE_MS {
            entry.state = State::Retired;
        }
    }
}

fn revision(entry: &Entry) -> String {
    sha256(
        serde_json::to_vec(&(
            &entry.cue,
            &entry.lesson,
            &entry.tool,
            &entry.error,
            &entry.path,
        ))
        .expect("lesson strings serialize"),
    )
}

fn digest(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn line(text: &str, limit: usize) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(limit)
        .collect()
}

fn walk(directory: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            walk(&entry.path(), files)?;
        } else if kind.is_file() {
            files.push(entry.path());
        }
    }
    Ok(())
}

fn lesson_file(file: &Path) -> bool {
    file.extension().is_some_and(|extension| extension == "md")
        && file
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name == "experiences")
        && file
            .file_name()
            .is_some_and(|name| name != "index.md" && name != "log.md")
}

fn old_lessons(directory: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    walk(directory, &mut files)?;
    files.retain(|file| lesson_file(file));
    files.sort();
    Ok(files)
}
