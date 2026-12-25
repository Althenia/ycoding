use crate::session::prompt_cache::sha256;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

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
struct Compared {
    id: String,
    session: String,
    cohort: Cohort,
    ranked: bool,
    left_out: Vec<String>,
    needed: bool,
    at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Verdict {
    cohort: Cohort,
    policy: Policy,
    at_ms: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Book {
    salt: String,
    settled: Vec<Settled>,
    compared: Vec<Compared>,
    verdicts: Vec<Verdict>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Arm {
    pub sessions: usize,
    pub needed: usize,
}

impl Arm {
    fn rate(self) -> f64 {
        self.needed as f64 / self.sessions.max(1) as f64
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub cohort: Cohort,
    pub policy: Policy,
    pub decisions: usize,
    pub answered: usize,
    pub unresolved: usize,
    pub abstained: usize,
    pub cancelled: usize,
    pub failures: u32,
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
    pub from_ms: i64,
    pub to_ms: i64,
}

type Clock = Box<dyn Fn() -> i64 + Send + Sync>;
type Draw = Box<dyn Fn(&str) -> bool + Send + Sync>;

pub struct Feedback {
    path: Option<PathBuf>,
    clock: Clock,
    draw: Option<Draw>,
    book: Mutex<Book>,
    saving: Mutex<()>,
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
        let book = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Book::default(),
            Err(error) => return Err(error),
        };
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
        let feedback = self.clone();
        crate::exec::spawn_blocking(move || {
            if let Err(error) = feedback.save() {
                tracing::warn!(error = %error, "decision feedback was not saved");
            }
        })
        .detach();
    }

    pub fn off(&self, workflow: &str, version: &str) -> bool {
        let now = (self.clock)();
        locked(&self.book)
            .verdicts
            .iter()
            .rev()
            .find(|verdict| {
                verdict.cohort.workflow == workflow && verdict.cohort.version == version
            })
            .is_some_and(|verdict| verdict.policy == Policy::Off && !expired(verdict.at_ms, now))
    }

    pub fn record(&self, decision: Decision) {
        let now = (self.clock)();
        let mut book = locked(&self.book);
        let id = digest(
            &book.salt,
            &format!("{}\n{}", decision.session, decision.identity),
        );
        let unsettled =
            |settlement| matches!(settlement, Settlement::Failed | Settlement::Cancelled);
        let failed = u32::from(decision.settlement == Settlement::Failed);
        let mut failures = failed;
        if let Some(index) = book.settled.iter().position(|entry| entry.id == id) {
            let entry = &mut book.settled[index];
            entry.failures += failed;
            if unsettled(decision.settlement) || !unsettled(entry.settlement) {
                entry.reused += u32::from(decision.cached);
                return;
            }
            failures = book.settled.remove(index).failures;
        }
        book.settled.push(Settled {
            id,
            cohort: decision.cohort,
            settlement: decision.settlement,
            reused: u32::from(decision.cached),
            failures,
            latency_ms: decision.latency_ms,
            validation_failures: decision.validation_failures,
            escalated: decision.escalated,
            tokens: decision.tokens,
            tokens_complete: decision.tokens_complete,
            at_ms: now,
        });
        book.expire(now);
    }

    pub fn ranks(&self, contest: Contest) -> bool {
        let now = (self.clock)();
        let mut book = locked(&self.book);
        book.expire(now);
        let session = digest(&book.salt, &contest.session);
        let ranked = self.draw.as_ref().map_or_else(
            || book.arm(&contest.cohort, &session),
            |draw| draw(&contest.session),
        );
        let id = digest(&book.salt, &format!("{session}\n{}", contest.identity));
        if let Some(entry) = book.compared.iter().find(|entry| entry.id == id) {
            return entry.ranked;
        }
        let same = contest.ranked_out.iter().collect::<BTreeSet<_>>()
            == contest.usual_out.iter().collect::<BTreeSet<_>>();
        if same {
            return ranked;
        }
        let left_out = if ranked {
            contest.ranked_out
        } else {
            contest.usual_out
        }
        .iter()
        .map(|item| digest(&book.salt, item))
        .collect();
        let cohort = contest.cohort.clone();
        book.compared.push(Compared {
            id,
            session,
            cohort: contest.cohort,
            ranked,
            left_out,
            needed: false,
            at_ms: now,
        });
        book.review(&cohort, now);
        ranked
    }

    /// Records both orders of a decision whose ranking is never used.
    pub fn watches(&self, contest: Contest) {
        let now = (self.clock)();
        let mut book = locked(&self.book);
        book.expire(now);
        let session = digest(&book.salt, &contest.session);
        for (ranked, left_out) in [(true, contest.ranked_out), (false, contest.usual_out)] {
            let id = digest(
                &book.salt,
                &format!("{session}\n{}\n{ranked}", contest.identity),
            );
            if book.compared.iter().any(|entry| entry.id == id) {
                continue;
            }
            let left_out = left_out
                .iter()
                .map(|item| digest(&book.salt, item))
                .collect();
            book.compared.push(Compared {
                id,
                session: session.clone(),
                cohort: contest.cohort.clone(),
                ranked,
                left_out,
                needed: false,
                at_ms: now,
            });
        }
    }

    pub fn needed(&self, session: &str, workflow: &str, item: &str) -> bool {
        let now = (self.clock)();
        let mut book = locked(&self.book);
        if book.compared.is_empty() {
            return false;
        }
        let (session, item) = (digest(&book.salt, session), digest(&book.salt, item));
        let matches = |entry: &Compared| {
            entry.session == session
                && entry.cohort.workflow == workflow
                && entry.left_out.contains(&item)
        };
        if watched(workflow) {
            let mut found = false;
            for entry in book.compared.iter_mut().filter(|entry| matches(entry)) {
                found |= !std::mem::replace(&mut entry.needed, true);
            }
            return found;
        }
        let Some(entry) = book.compared.iter_mut().rev().find(|entry| matches(entry)) else {
            return false;
        };
        if std::mem::replace(&mut entry.needed, true) {
            return false;
        }
        let cohort = entry.cohort.clone();
        book.review(&cohort, now);
        true
    }

    pub fn rows(&self) -> Vec<Row> {
        let mut book = locked(&self.book).clone();
        book.expire((self.clock)());
        let mut cohorts = BTreeMap::<&Cohort, Vec<&Settled>>::new();
        for entry in &book.settled {
            cohorts.entry(&entry.cohort).or_default().push(entry);
        }
        cohorts
            .into_iter()
            .map(|(cohort, entries)| book.row(cohort, &entries))
            .collect()
    }

    pub fn report(&self) -> String {
        let now = (self.clock)();
        let rows = self.rows();
        if rows.is_empty() {
            return "no helper decisions in the last 30 days".to_owned();
        }
        rows.iter()
            .map(|row| row.report(now))
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

fn watched(workflow: &str) -> bool {
    workflow == super::workflows::CHILD_MODEL
}

fn expired(at: i64, now: i64) -> bool {
    now.saturating_sub(at) > WINDOW_MS
}

impl Book {
    fn verdict(&self, cohort: &Cohort) -> Option<&Verdict> {
        self.verdicts
            .iter()
            .find(|verdict| verdict.cohort == *cohort)
    }

    fn policy(&self, cohort: &Cohort) -> Policy {
        self.verdict(cohort)
            .map_or(Policy::Trial, |verdict| verdict.policy)
    }

    fn arm(&self, cohort: &Cohort, session: &str) -> bool {
        let draw = digest(&self.salt, &format!("{}\n{session}", cohort.workflow));
        let draw = u32::from_str_radix(&draw[..8], 16).unwrap_or(0);
        match self.policy(cohort) {
            Policy::Trial => draw.is_multiple_of(2),
            Policy::On => !draw.is_multiple_of(CONTROL_IN),
            Policy::Off => false,
        }
    }

    fn expire(&mut self, now: i64) {
        self.settled.retain(|entry| !expired(entry.at_ms, now));
        self.compared.retain(|entry| !expired(entry.at_ms, now));
        self.verdicts.retain(|verdict| !expired(verdict.at_ms, now));
        let excess = self.settled.len().saturating_sub(RECORDS);
        self.settled.drain(..excess);
        let excess = self.compared.len().saturating_sub(RECORDS);
        self.compared.drain(..excess);
    }

    fn arms(&self, cohort: &Cohort) -> (Arm, Arm) {
        let since = self
            .verdict(cohort)
            .map_or(i64::MIN, |verdict| verdict.at_ms);
        let arm = |ranked| {
            let mut sessions = BTreeMap::<&str, bool>::new();
            for entry in self.compared.iter().filter(|entry| {
                entry.ranked == ranked && entry.cohort == *cohort && entry.at_ms > since
            }) {
                *sessions.entry(&entry.session).or_default() |= entry.needed;
            }
            Arm {
                sessions: sessions.len(),
                needed: sessions.values().filter(|needed| **needed).count(),
            }
        };
        (arm(true), arm(false))
    }

    fn review(&mut self, cohort: &Cohort, now: i64) {
        let current = self.policy(cohort);
        let (ranked, usual) = self.arms(cohort);
        let smaller = ranked.sessions.min(usual.sessions);
        if smaller < SESSIONS {
            return;
        }
        let pooled =
            (ranked.needed + usual.needed) as f64 / (ranked.sessions + usual.sessions) as f64;
        let error = (pooled
            * (1.0 - pooled)
            * (1.0 / ranked.sessions as f64 + 1.0 / usual.sessions as f64))
            .sqrt();
        let gain = usual.rate() - ranked.rate();
        let next = if gain > CERTAINTY * error {
            Policy::On
        } else if gain < -CERTAINTY * error
            || (current == Policy::Trial && smaller >= SESSIONS_LIMIT)
        {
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
            ranked_sessions = ranked.sessions,
            usual_sessions = usual.sessions,
            "decision policy changed"
        );
        self.verdicts.retain(|verdict| verdict.cohort != *cohort);
        self.verdicts.push(Verdict {
            cohort: cohort.clone(),
            policy: next,
            at_ms: now,
        });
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
        let (ranked, usual) = self.arms(cohort);
        Row {
            cohort: cohort.clone(),
            policy: self.policy(cohort),
            decisions: entries.len(),
            answered: count(Settlement::Answered),
            unresolved: count(Settlement::Unresolved),
            abstained: count(Settlement::Abstained),
            cancelled: count(Settlement::Cancelled),
            failures: entries.iter().map(|entry| entry.failures).sum(),
            reused: entries.iter().map(|entry| entry.reused).sum(),
            first_try: valid.len() - repaired,
            repaired,
            escalated: entries.iter().filter(|entry| entry.escalated).count(),
            tokens: entries.iter().filter_map(|entry| entry.tokens).sum(),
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
            ranked,
            usual,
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
                "  {} decisions, {} to {} minutes ago: {} answered, {} unclear, {} declined, {} cancelled; {} failed requests, {} reused",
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
                "  valid at first try: {} of {}; repaired: {}; second model asked: {}",
                self.first_try,
                self.first_try + self.repaired,
                self.repaired,
                self.escalated
            ),
            format!(
                "  tokens: {} in {} of {} decisions, {} of them only partly reported, unknown in the rest; priced usage is listed under decision",
                self.tokens, self.tokens_reported, self.decisions, self.tokens_incomplete
            ),
        ];
        if let Some([middle, high, highest]) = self.latency_ms {
            lines.push(format!(
                "  time: p50 {middle} ms, p95 {high} ms, p99 {highest} ms"
            ));
        }
        if self.ranked.sessions + self.usual.sessions > 0 || self.policy != Policy::Trial {
            let arm = |arm: Arm| format!("{} of {} Sessions", arm.needed, arm.sessions);
            lines.push(format!(
                "  a left-out item was needed later: {} with the ranking, {} with the usual order; no later need seen is not counted as a success",
                arm(self.ranked),
                arm(self.usual)
            ));
            lines.push(match self.policy {
                _ if watched(&self.cohort.workflow) => {
                    "  shadow only: recorded, the ranking never changes which model runs".to_owned()
                }
                Policy::Trial => format!(
                    "  trial: half of the Sessions use the ranking; no claim before {SESSIONS} Sessions in each group and a clear difference"
                ),
                Policy::On => format!(
                    "  on: proven better; 1 in {CONTROL_IN} Sessions keeps the usual order as a check"
                ),
                Policy::Off => {
                    "  off: no proven benefit; the usual order is used for 30 days without asking a model".to_owned()
                }
            });
        }
        lines.join("\n")
    }
}
