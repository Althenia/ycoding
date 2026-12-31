use crate::{observability::retrieval::Work, session::prompt_cache::sha256};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};
use ycoding_schema::{DomainDecode, JsonValue, session_event::WorkCompleted};

const SESSIONS: usize = 30;
const SESSIONS_LIMIT: usize = 300;
const CERTAINTY: f64 = 1.96;
const CONTROL_IN: u32 = 5;
const RECORDS: usize = 2_000;
const WINDOW_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const FILE: &str = "feedback.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Settlement {
    Answered,
    Unresolved,
    Abstained,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Policy {
    #[default]
    Trial,
    On,
    Off,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Cohort {
    pub workflow: String,
    pub version: String,
    pub model: String,
}

#[derive(Clone, Debug)]
pub struct Decision {
    pub identity: String,
    pub session: String,
    pub cohort: Cohort,
    pub settlement: Settlement,
    pub cached: bool,
    pub latency_ms: u64,
    pub validation_failures: u32,
    pub escalated: bool,
    pub tokens: Option<u64>,
    pub tokens_complete: bool,
}

#[derive(Clone, Debug)]
pub struct Contest {
    pub identity: String,
    pub session: String,
    pub cohort: Cohort,
    pub ranked_out: Vec<String>,
    pub usual_out: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Settled {
    id: String,
    cohort: Cohort,
    settlement: Settlement,
    reused: u32,
    failures: u32,
    latency_ms: u64,
    validation_failures: u32,
    escalated: bool,
    tokens: Option<u64>,
    tokens_complete: bool,
    at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Recall {
    prompt: String,
    scope: String,
    shown: Vec<String>,
    used: bool,
    omitted_read: bool,
    verified: bool,
    corrected: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecallCounts {
    pub used: usize,
    pub omitted_read: usize,
    pub verified: usize,
    pub corrected: usize,
}

pub(crate) struct Delivery<'a> {
    pub prompt: &'a str,
    pub scope: &'a str,
    pub shown: Vec<String>,
}

pub(crate) enum Observation<'a> {
    Read { scope: &'a str, item: &'a str },
    Correction { scope: &'a str, item: &'a str },
    Completed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Compared {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recall: Option<Recall>,
    id: String,
    session: String,
    cohort: Cohort,
    ranked_out: Vec<String>,
    usual_out: Vec<String>,
    ranked_needed: bool,
    usual_needed: bool,
    since: Option<i64>,
    at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Verdict {
    cohort: Cohort,
    policy: Policy,
    at_ms: i64,
    #[serde(default)]
    evidence: Option<ReviewEvidence>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ReviewEvidence {
    labelled: usize,
    ranked: usize,
    usual: usize,
    unknown: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Book {
    salt: String,
    settled: Vec<Settled>,
    #[serde(default)]
    pairs: Vec<Compared>,
    #[serde(default)]
    policies: Vec<Verdict>,
    #[serde(default)]
    prepared: Vec<Row>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Arm {
    pub sessions: usize,
    pub needed: usize,
}

#[derive(Default)]
struct Comparison {
    ranked: Arm,
    usual: Arm,
    unknown: usize,
    different: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub cohort: Cohort,
    pub policy: Policy,
    pub decisions: usize,
    pub answered: usize,
    pub unresolved: usize,
    pub abstained: usize,
    pub cancelled: usize,
    pub failures: u32,
    #[serde(default)]
    pub recovered: usize,
    #[serde(default)]
    review: Option<ReviewEvidence>,
    pub reused: u32,
    pub first_try: usize,
    pub repaired: usize,
    pub escalated: usize,
    pub tokens: u64,
    pub tokens_reported: usize,
    pub tokens_incomplete: usize,
    pub latency_ms: Option<[u64; 3]>,
    pub ranked: Arm,
    pub usual: Arm,
    pub unknown: usize,
    #[serde(default)]
    pub recall: RecallCounts,
    pub from_ms: i64,
    pub to_ms: i64,
}

type Clock = Box<dyn Fn() -> i64 + Send + Sync>;
type Draw = Box<dyn Fn(&str) -> bool + Send + Sync>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SaveState {
    Idle,
    Scheduled,
    Changed,
}

pub struct Feedback {
    path: Option<PathBuf>,
    clock: Clock,
    draw: Option<Draw>,
    book: Mutex<Book>,
    saving: Mutex<()>,
    pending: Mutex<SaveState>,
    completions: Mutex<Option<(ycoding_store::WeakClient, ycoding_store::Observation)>>,
}

impl Default for Feedback {
    fn default() -> Self {
        Self::with(None, Book::default())
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn digest(salt: &str, value: &str) -> String {
    sha256(&format!("{salt}\n{value}"))[..16].to_owned()
}

impl Feedback {
    pub fn open(data: &Path) -> io::Result<Self> {
        let path = data.join("decision").join(FILE);
        let mut book: Book = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Book::default(),
            Err(error) => return Err(error),
        };
        let needs_projection = book.prepared.is_empty() && !book.settled.is_empty();
        book.expire(chrono::Utc::now().timestamp_millis());
        if needs_projection {
            for entry in &mut book.settled {
                entry.reused = entry.reused.min(1);
                entry.failures = entry.failures.min(1);
            }
            let cohorts = book
                .settled
                .iter()
                .map(|entry| entry.cohort.clone())
                .collect::<BTreeSet<_>>();
            for cohort in cohorts {
                book.prepare(&cohort);
            }
        }
        Ok(Self::with(Some(path), book))
    }

    fn with(path: Option<PathBuf>, mut book: Book) -> Self {
        if book.salt.is_empty() {
            book.salt = crate::platform::identifier("salt-").unwrap_or_default();
        }
        Self {
            path,
            clock: Box::new(|| chrono::Utc::now().timestamp_millis()),
            draw: None,
            book: Mutex::new(book),
            saving: Mutex::new(()),
            pending: Mutex::new(SaveState::Idle),
            completions: Mutex::default(),
        }
    }

    pub fn with_clock(mut self, clock: impl Fn() -> i64 + Send + Sync + 'static) -> Self {
        self.clock = Box::new(clock);
        self
    }

    pub fn with_draw(mut self, draw: impl Fn(&str) -> bool + Send + Sync + 'static) -> Self {
        self.draw = Some(Box::new(draw));
        self
    }

    pub fn save(&self) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let _saving = locked(&self.saving);
        let book = locked(&self.book).clone();
        if let Some(directory) = path.parent() {
            fs::create_dir_all(directory)?;
        }
        let staging = path.with_extension("tmp");
        let mut file = fs::File::create(&staging)?;
        file.write_all(&serde_json::to_vec(&book)?)?;
        file.sync_all()?;
        fs::rename(staging, path)
    }

    pub(crate) fn save_later(self: &Arc<Self>) {
        if self.path.is_none() {
            return;
        }
        let mut pending = locked(&self.pending);
        if *pending != SaveState::Idle {
            *pending = SaveState::Changed;
            return;
        }
        let feedback = self.clone();
        match crate::exec::try_spawn_blocking(move || {
            loop {
                if let Err(error) = feedback.save() {
                    tracing::warn!(error = %error, "decision feedback was not saved");
                }
                let mut pending = locked(&feedback.pending);
                if *pending != SaveState::Changed {
                    *pending = SaveState::Idle;
                    break;
                }
                *pending = SaveState::Scheduled;
            }
        }) {
            Ok(task) => {
                *pending = SaveState::Scheduled;
                task.detach();
            }
            Err(_) => tracing::warn!("decision feedback writer unavailable"),
        }
    }

    pub(super) fn has_disabled_ranking(&self, workflow: &str, version: &str) -> bool {
        let now = (self.clock)();
        locked(&self.book).policies.iter().any(|verdict| {
            verdict.policy == Policy::Off
                && verdict.cohort.workflow == workflow
                && verdict.cohort.version == version
                && !expired(verdict.at_ms, now)
        })
    }

    pub fn off(&self, cohort: &Cohort) -> bool {
        let now = (self.clock)();
        locked(&self.book)
            .verdict(cohort)
            .is_some_and(|verdict| verdict.policy == Policy::Off && !expired(verdict.at_ms, now))
    }

    pub(super) fn local_recall_cohort(
        &self,
        scope: &str,
        space: Option<&str>,
        intent: crate::resources::recall::router::Intent,
    ) -> Cohort {
        use crate::resources::recall::router::{LOCAL_REVISION, Profile};
        let binding = digest(
            &locked(&self.book).salt,
            &format!("{scope}\n{}", space.unwrap_or("lexical")),
        );
        Cohort {
            workflow: super::workflows::RECALL.to_owned(),
            version: format!(
                "{LOCAL_REVISION}:{}:{}",
                Profile::Routed.revision(),
                intent.as_str()
            ),
            model: format!("local/{binding}"),
        }
    }

    pub fn record(&self, decision: Decision) {
        let now = (self.clock)();
        let mut book = locked(&self.book);
        book.expire(now);
        let id = digest(
            &book.salt,
            &format!("{}\n{}", decision.session, decision.identity),
        );
        let unsettled =
            |settlement| matches!(settlement, Settlement::Failed | Settlement::Cancelled);
        let cohort = decision.cohort;
        let mut failures = u32::from(decision.settlement == Settlement::Failed);
        let mut reused = u32::from(decision.cached);
        if let Some(index) = book
            .settled
            .iter()
            .position(|entry| entry.id == id && entry.cohort == cohort)
        {
            let entry = &mut book.settled[index];
            failures = failures.max(entry.failures);
            reused = reused.max(entry.reused);
            if unsettled(decision.settlement) || !unsettled(entry.settlement) {
                if (entry.failures, entry.reused) != (failures, reused) {
                    entry.failures = failures;
                    entry.reused = reused;
                    book.prepare(&cohort);
                }
                return;
            }
            book.settled.remove(index);
        }
        book.settled.push(Settled {
            id,
            cohort: cohort.clone(),
            settlement: decision.settlement,
            reused,
            failures,
            latency_ms: decision.latency_ms,
            validation_failures: decision.validation_failures,
            escalated: decision.escalated,
            tokens: decision.tokens,
            tokens_complete: decision.tokens_complete,
            at_ms: now,
        });
        book.bound();
        book.prepare(&cohort);
    }

    pub(super) fn follow(self: &Arc<Self>, client: &ycoding_store::Client) {
        let mut completions = locked(&self.completions);
        if completions
            .as_ref()
            .is_some_and(|(current, _)| current.refers_to(client))
        {
            return;
        }
        let weak = Arc::downgrade(self);
        let registered = client.observe_event_batches(
            move |events| {
                let Some(feedback) = weak.upgrade() else {
                    return false;
                };
                for event in events {
                    if event.type_.as_str() != Some("session.work.completed.1") {
                        continue;
                    }
                    let Ok(receipt) = WorkCompleted::decode(&event.data) else {
                        continue;
                    };
                    let fields = receipt.0.0;
                    let Some(JsonValue::String(session)) = fields.get(&"sessionID".into()) else {
                        continue;
                    };
                    let Some(JsonValue::String(prompt)) = fields.get(&"inputID".into()) else {
                        continue;
                    };
                    if *session == event.aggregate_id
                        && let (Some(owner), Some(prompt)) = (session.as_str(), prompt.as_str())
                    {
                        feedback.observe(owner, prompt, Observation::Completed);
                    }
                }
                true
            },
            || Work::Skipped.record(1),
        );
        match registered {
            Ok(subscription) => *completions = Some((client.downgrade(), subscription)),
            Err(_) => Work::Skipped.record(1),
        }
    }

    pub(super) fn applies(&self, session: &str, cohort: &Cohort) -> bool {
        let mut book = locked(&self.book);
        book.expire((self.clock)());
        self.use_order(&book, cohort, session)
    }

    fn use_order(&self, book: &Book, cohort: &Cohort, session: &str) -> bool {
        !watched(&cohort.workflow)
            && book.policy(cohort) == Policy::On
            && self.draw.as_ref().map_or_else(
                || book.arm(cohort, &digest(&book.salt, session)),
                |draw| draw(session),
            )
    }

    pub fn ranks(&self, contest: Contest) -> bool {
        self.compare(contest, true, None)
    }

    pub fn watches(&self, contest: Contest) {
        self.compare(contest, false, None);
    }

    pub(super) fn recalled(self: &Arc<Self>, contest: Contest, delivery: Delivery<'_>) {
        self.compare(contest, false, Some(delivery));
        self.save_later();
    }

    fn compare(&self, contest: Contest, apply: bool, delivery: Option<Delivery<'_>>) -> bool {
        let now = (self.clock)();
        let mut book = locked(&self.book);
        book.expire(now);
        let session = digest(&book.salt, &contest.session);
        let cohort = contest.cohort;
        if book.policy(&cohort) == Policy::Off
            && !book
                .pairs
                .iter()
                .any(|pair| pair.session == session && pair.cohort == cohort)
        {
            return false;
        }
        let active = apply && self.use_order(&book, &cohort, &contest.session);
        let prompt = delivery
            .as_ref()
            .map(|d| digest(&book.salt, d.prompt))
            .unwrap_or_default();
        let id = digest(
            &book.salt,
            &format!("{session}{prompt}\n{}", contest.identity),
        );
        if book
            .pairs
            .iter()
            .any(|entry| entry.id == id && entry.cohort == cohort)
        {
            return active;
        }
        let identities = |keys: Vec<String>| {
            let mut ids = keys
                .into_iter()
                .map(|key| digest(&book.salt, &key))
                .collect::<Vec<_>>();
            ids.sort_unstable();
            ids.dedup();
            ids
        };
        let ranked_out = identities(contest.ranked_out);
        let usual_out = identities(contest.usual_out);
        if ranked_out == usual_out && delivery.is_none() {
            return active;
        }
        let recall = delivery.map(|delivery| Recall {
            prompt,
            scope: digest(&book.salt, delivery.scope),
            shown: identities(delivery.shown),
            used: false,
            omitted_read: false,
            verified: false,
            corrected: false,
        });
        let since = book.verdict(&cohort).map(|v| v.at_ms);
        book.pairs.push(Compared {
            id,
            session,
            cohort: cohort.clone(),
            ranked_out,
            usual_out,
            ranked_needed: false,
            usual_needed: false,
            since,
            at_ms: now,
            recall,
        });
        book.bound();
        book.prepare_comparison(&cohort);
        active
    }

    pub fn needed(&self, session: &str, workflow: &str, item: &str) -> bool {
        let now = (self.clock)();
        let mut book = locked(&self.book);
        book.expire(now);
        let session = digest(&book.salt, session);
        let item = digest(&book.salt, item);
        let Some(index) = book.pairs.iter().rposition(|pair| {
            pair.session == session
                && pair.cohort.workflow == workflow
                && (workflow == super::workflows::RECALL
                    || pair.ranked_out.contains(&item)
                    || pair.usual_out.contains(&item))
        }) else {
            return false;
        };
        if book.pairs[index].recall.is_some() {
            return false;
        }
        book.label(index, &item, now)
    }

    pub(super) fn observe(
        self: &Arc<Self>,
        session: &str,
        prompt: &str,
        observation: Observation<'_>,
    ) {
        let now = (self.clock)();
        let mut book = locked(&self.book);
        book.expire(now);
        let session = digest(&book.salt, session);
        let prompt = digest(&book.salt, prompt);
        let Some(index) = book.pairs.iter().rposition(|pair| {
            pair.session == session
                && pair.cohort.workflow == super::workflows::RECALL
                && pair
                    .recall
                    .as_ref()
                    .is_some_and(|recall| recall.prompt == prompt)
        }) else {
            return;
        };
        let (scope, item) = match observation {
            Observation::Read { scope, item } | Observation::Correction { scope, item } => {
                (digest(&book.salt, scope), digest(&book.salt, item))
            }
            Observation::Completed => (String::new(), String::new()),
        };
        let pair = &mut book.pairs[index];
        let Some(recall) = pair.recall.as_mut() else {
            return;
        };
        let shown = recall.shown.contains(&item);
        let (flag, work) = match observation {
            Observation::Completed => (&mut recall.verified, Work::VerifiedWork),
            Observation::Read { .. } if scope == recall.scope && shown => {
                (&mut recall.used, Work::ReferenceUsed)
            }
            Observation::Read { .. }
                if scope == recall.scope
                    && (pair.ranked_out.contains(&item) || pair.usual_out.contains(&item)) =>
            {
                (&mut recall.omitted_read, Work::OmittedRead)
            }
            Observation::Correction { .. } if scope == recall.scope && shown => {
                (&mut recall.corrected, Work::CorrectedReference)
            }
            _ => return,
        };
        let newly_seen = !std::mem::replace(flag, true);
        let cohort = pair.cohort.clone();
        let labelled = work == Work::OmittedRead
            && pair.ranked_out != pair.usual_out
            && book.label(index, &item, now);
        if newly_seen {
            work.record(1);
            if !labelled {
                book.prepare_comparison(&cohort);
            }
        }
        drop(book);
        if newly_seen || labelled {
            self.save_later();
        }
    }

    pub fn rows(&self) -> Vec<Row> {
        let now = (self.clock)();
        locked(&self.book)
            .prepared
            .iter()
            .filter(|row| !expired(row.to_ms, now))
            .cloned()
            .collect()
    }

    pub fn report(&self) -> String {
        render(&self.rows(), (self.clock)())
    }

    pub fn saved_report(data: &Path) -> io::Result<String> {
        #[derive(Deserialize)]
        struct Report {
            prepared: Option<Vec<Row>>,
        }
        let bytes = match fs::read(data.join("decision").join(FILE)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(render(&[], 0)),
            Err(error) => return Err(error),
        };
        let report: Report = serde_json::from_slice(&bytes)?;
        Ok(match report.prepared {
            Some(rows) => render(&rows, chrono::Utc::now().timestamp_millis()),
            None => "helper decision report not prepared yet".to_owned(),
        })
    }
}

fn render(rows: &[Row], now: i64) -> String {
    let reports = rows
        .iter()
        .filter(|row| !expired(row.to_ms, now))
        .map(|row| row.report(now))
        .collect::<Vec<_>>();
    if reports.is_empty() {
        return "no helper decisions in the last 30 days".to_owned();
    }
    reports.join("\n\n")
}

fn watched(workflow: &str) -> bool {
    workflow == super::workflows::CHILD_MODEL
}
fn expired(at: i64, now: i64) -> bool {
    now.saturating_sub(at) > WINDOW_MS
}

impl Book {
    fn verdict(&self, cohort: &Cohort) -> Option<&Verdict> {
        self.policies
            .iter()
            .find(|verdict| verdict.cohort == *cohort)
    }
    fn policy(&self, cohort: &Cohort) -> Policy {
        self.verdict(cohort).map_or(Policy::Trial, |v| v.policy)
    }
    fn arm(&self, cohort: &Cohort, session: &str) -> bool {
        let draw = digest(&self.salt, &format!("{}\n{session}", cohort.workflow));
        !u32::from_str_radix(&draw[..8], 16)
            .unwrap_or(0)
            .is_multiple_of(CONTROL_IN)
    }

    fn expire(&mut self, now: i64) {
        let mut affected = BTreeSet::new();
        self.settled.retain(|row| {
            if expired(row.at_ms, now) {
                affected.insert(row.cohort.clone());
                return false;
            }
            true
        });
        self.pairs.retain(|row| {
            if expired(row.at_ms, now) {
                affected.insert(row.cohort.clone());
                return false;
            }
            true
        });
        self.policies.retain(|row| {
            if expired(row.at_ms, now) {
                affected.insert(row.cohort.clone());
                return false;
            }
            true
        });
        for cohort in affected {
            self.prepare(&cohort);
        }
    }

    fn bound(&mut self) {
        if self.settled.len() > RECORDS {
            let first = self.settled.remove(0);
            self.prepare(&first.cohort);
        }
        if self.pairs.len() > RECORDS {
            let first = self.pairs.remove(0);
            self.prepare_comparison(&first.cohort);
        }
        if self.policies.len() > RECORDS {
            let first = self.policies.remove(0);
            self.prepare_comparison(&first.cohort);
        }
    }

    fn prepare(&mut self, cohort: &Cohort) {
        let entries = self
            .settled
            .iter()
            .filter(|entry| entry.cohort == *cohort)
            .collect::<Vec<_>>();
        let index = self.prepared.binary_search_by(|row| row.cohort.cmp(cohort));
        if entries.is_empty() {
            if let Ok(index) = index {
                self.prepared.remove(index);
            }
            return;
        }
        let row = self.row(cohort, &entries);
        match index {
            Ok(index) => self.prepared[index] = row,
            Err(index) => self.prepared.insert(index, row),
        }
    }

    fn label(&mut self, index: usize, item: &str, now: i64) -> bool {
        let pair = &mut self.pairs[index];
        let before = (pair.ranked_needed, pair.usual_needed);
        pair.ranked_needed |= pair.ranked_out.iter().any(|id| id == item);
        pair.usual_needed |= pair.usual_out.iter().any(|id| id == item);
        if before == (pair.ranked_needed, pair.usual_needed) {
            return false;
        }
        let cohort = pair.cohort.clone();
        let since = pair.since;
        if since == self.verdict(&cohort).map(|v| v.at_ms)
            && self.policy(&cohort) != Policy::Off
            && !watched(&cohort.workflow)
        {
            self.review(&cohort, now);
        }
        self.prepare_comparison(&cohort);
        true
    }

    fn recall(&self, cohort: &Cohort) -> RecallCounts {
        if cohort.workflow != super::workflows::RECALL {
            return RecallCounts::default();
        }
        let mut sessions = BTreeMap::<&str, [bool; 4]>::new();
        for pair in self.pairs.iter().filter(|p| p.cohort == *cohort) {
            let Some(recall) = &pair.recall else { continue };
            let seen = sessions.entry(&pair.session).or_default();
            seen[0] |= recall.used;
            seen[1] |= recall.omitted_read;
            seen[2] |= recall.verified;
            seen[3] |= recall.corrected;
        }
        let count = |index: usize| sessions.values().filter(|v| v[index]).count();
        RecallCounts {
            used: count(0),
            omitted_read: count(1),
            verified: count(2),
            corrected: count(3),
        }
    }

    fn prepare_comparison(&mut self, cohort: &Cohort) {
        let Ok(index) = self.prepared.binary_search_by(|row| row.cohort.cmp(cohort)) else {
            return;
        };
        let comparison = self.comparison(cohort);
        let policy = self.policy(cohort);
        let review = self.verdict(cohort).and_then(|v| v.evidence);
        let recall = self.recall(cohort);
        let row = &mut self.prepared[index];
        row.recall = recall;
        row.review = review;
        row.policy = policy;
        row.ranked = comparison.ranked;
        row.usual = comparison.usual;
        row.unknown = comparison.unknown;
    }

    fn comparison(&self, cohort: &Cohort) -> Comparison {
        if self.policy(cohort) == Policy::Off {
            return Comparison::default();
        }
        let since = self.verdict(cohort).map(|v| v.at_ms);
        let mut sessions = BTreeMap::<&str, (bool, bool)>::new();
        for pair in self
            .pairs
            .iter()
            .filter(|p| p.cohort == *cohort && p.since == since && p.ranked_out != p.usual_out)
        {
            let counts = sessions.entry(&pair.session).or_default();
            counts.0 |= pair.ranked_needed;
            counts.1 |= pair.usual_needed;
        }
        let mut comparison = Comparison::default();
        for (ranked, usual) in sessions.into_values() {
            if !ranked && !usual {
                comparison.unknown += 1;
                continue;
            }
            comparison.ranked.sessions += 1;
            comparison.usual.sessions += 1;
            comparison.ranked.needed += usize::from(ranked);
            comparison.usual.needed += usize::from(usual);
            comparison.different += usize::from(ranked != usual);
        }
        comparison
    }

    fn review(&mut self, cohort: &Cohort, now: i64) {
        let current = self.policy(cohort);
        if current == Policy::Off {
            return;
        }
        let Comparison {
            ranked,
            usual,
            different,
            unknown,
        } = self.comparison(cohort);
        if ranked.sessions < SESSIONS {
            return;
        }
        let margin = ranked.needed.abs_diff(usual.needed).saturating_sub(1) as f64;
        let clear = margin > CERTAINTY * (different as f64).sqrt();
        let next = if clear && usual.needed > ranked.needed {
            Policy::On
        } else if clear || (current == Policy::Trial && ranked.sessions >= SESSIONS_LIMIT) {
            Policy::Off
        } else {
            return;
        };
        if next == current {
            return;
        }
        tracing::info!(
            workflow = cohort.workflow.as_str(),
            from = ?current,
            to = ?next,
            labelled_sessions = ranked.sessions,
            "decision policy changed"
        );
        self.policies.retain(|verdict| verdict.cohort != *cohort);
        self.policies.push(Verdict {
            cohort: cohort.clone(),
            policy: next,
            at_ms: now,
            evidence: Some(ReviewEvidence {
                labelled: ranked.sessions,
                ranked: ranked.needed,
                usual: usual.needed,
                unknown,
            }),
        });
        self.bound();
    }

    fn row(&self, cohort: &Cohort, entries: &[&Settled]) -> Row {
        let count = |settlement| {
            entries
                .iter()
                .filter(|entry| entry.settlement == settlement)
                .count()
        };
        let valid = entries
            .iter()
            .filter(|entry| {
                matches!(
                    entry.settlement,
                    Settlement::Answered | Settlement::Unresolved | Settlement::Abstained
                )
            })
            .collect::<Vec<_>>();
        let repaired = valid
            .iter()
            .filter(|entry| entry.validation_failures > 0)
            .count();
        let mut latencies = valid
            .iter()
            .map(|entry| entry.latency_ms)
            .collect::<Vec<_>>();
        latencies.sort_unstable();
        let percentile = |percent: usize| latencies[(latencies.len() * percent).div_ceil(100) - 1];
        let comparison = self.comparison(cohort);
        Row {
            cohort: cohort.clone(),
            policy: self.policy(cohort),
            decisions: entries.len(),
            answered: count(Settlement::Answered),
            unresolved: count(Settlement::Unresolved),
            abstained: count(Settlement::Abstained),
            cancelled: count(Settlement::Cancelled),
            failures: entries.iter().map(|entry| entry.failures).sum(),
            recovered: entries
                .iter()
                .filter(|entry| entry.failures > 0 && entry.settlement == Settlement::Answered)
                .count(),
            review: self.verdict(cohort).and_then(|v| v.evidence),
            reused: entries.iter().map(|entry| entry.reused).sum(),
            first_try: valid.len() - repaired,
            repaired,
            escalated: entries.iter().filter(|entry| entry.escalated).count(),
            tokens: entries
                .iter()
                .filter_map(|entry| entry.tokens)
                .fold(0, u64::saturating_add),
            tokens_reported: entries
                .iter()
                .filter(|entry| entry.tokens.is_some())
                .count(),
            tokens_incomplete: entries
                .iter()
                .filter(|entry| entry.tokens.is_some() && !entry.tokens_complete)
                .count(),
            latency_ms: (!latencies.is_empty())
                .then(|| [percentile(50), percentile(95), percentile(99)]),
            ranked: comparison.ranked,
            usual: comparison.usual,
            unknown: comparison.unknown,
            recall: self.recall(cohort),
            from_ms: entries.iter().map(|entry| entry.at_ms).min().unwrap_or(0),
            to_ms: entries.iter().map(|entry| entry.at_ms).max().unwrap_or(0),
        }
    }
}

impl Row {
    fn report(&self, now: i64) -> String {
        let model = if self.cohort.model.is_empty() {
            "no model"
        } else {
            &self.cohort.model
        };
        let minutes = |at: i64| now.saturating_sub(at).max(0) / 60_000;
        let mut lines = vec![
            format!(
                "{} · {model} · version {}",
                self.cohort.workflow, self.cohort.version
            ),
            format!(
                "  {} decisions, {} to {} minutes ago: {} answered, {} unclear, {} declined, {} cancelled; {} decisions with a failure, {} reused",
                self.decisions,
                minutes(self.from_ms),
                minutes(self.to_ms),
                self.answered,
                self.unresolved,
                self.abstained,
                self.cancelled,
                self.failures,
                self.reused
            ),
            format!(
                "  valid at first try: {} of {} valid replies; repaired: {}; second model asked: {}",
                self.first_try,
                self.first_try + self.repaired,
                self.repaired,
                self.escalated
            ),
            if self.tokens_reported == 0 {
                format!("  tokens: unknown in all {} decisions", self.decisions)
            } else {
                format!(
                    "  tokens: {} in {} of {} decisions, {} of them only partly reported, unknown in the rest; priced usage is listed under decision",
                    self.tokens, self.tokens_reported, self.decisions, self.tokens_incomplete
                )
            },
        ];
        let failed = self
            .decisions
            .saturating_sub(self.answered + self.unresolved + self.abstained + self.cancelled);
        if self.failures > 0 {
            lines.push(format!(
                "  after failure: {} recovered, {failed} still failed",
                self.recovered
            ));
        }
        if self.recall != RecallCounts::default() {
            lines.push(format!("  Recall by Session: {} opened a shown reference, {} read an omitted reference, {} completed work, {} corrected a reference. Completion alone does not show a benefit.", self.recall.used,self.recall.omitted_read,self.recall.verified,self.recall.corrected));
        }
        if let Some(review) = self.review {
            lines.push(format!(
                "  last policy change: {} labelled Sessions, {} ranking misses, {} usual misses, {} unknown",
                review.labelled, review.ranked, review.usual, review.unknown
            ));
        }
        if let Some([middle, high, highest]) = self.latency_ms {
            lines.push(format!(
                "  time: p50 {middle} ms, p95 {high} ms, p99 {highest} ms"
            ));
        }
        if self.ranked.sessions + self.unknown > 0 || self.policy != Policy::Trial {
            if self.ranked.sessions + self.unknown > 0 {
                let arm = |arm: Arm| format!("{} of {} Sessions", arm.needed, arm.sessions);
                lines.push(format!(
                "  a left-out item was needed later: {} with the ranking, {} with the usual order; {} unknown; no later need seen is not counted as a success",
                arm(self.ranked),
                arm(self.usual),
                self.unknown
            ));
            }
            lines.push(match self.policy {
                _ if watched(&self.cohort.workflow) => {
                    "  shadow only: recorded, the ranking never changes which model runs".to_owned()
                }
                Policy::Trial => format!(
                    "  shadow: the usual order stays until at least {SESSIONS} labelled Sessions show a clear difference"
                ),
                Policy::On => format!(
                    "  on: fewer observed omissions; 1 in {CONTROL_IN} Sessions keeps the usual order as a check"
                ),
                Policy::Off => {
                    "  off: no proven benefit; the usual order is used for 30 days without asking a model".to_owned()
                }
            });
        }
        lines.join("\n")
    }
}
