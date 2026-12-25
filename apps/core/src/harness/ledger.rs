use super::{Error, restore, signal};
use crate::resources::{
    memory::{
        experience as stored,
        format::sha256,
        okf::{self, Parsed},
    },
    recall::event::{Delivery, Event, Lesson, NormalizedError},
};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Reverse,
    collections::BTreeSet,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

pub const CAPACITY: usize = 900;
pub const CLAIM_MATCHES: u64 = 30;
const TRIAL_MATCHES: u64 = 10;
const IDLE_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const OPEN_LIMIT: usize = 1_000;
const WITHHELD_IN: u32 = 5;
const BOOK: &str = "lessons.json";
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
        (self.matches > 0).then(|| self.returned as f64 / self.matches as f64)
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
}

impl Status {
    pub fn stored(&self) -> usize {
        self.candidate + self.active + self.retired
    }

    pub fn claim(&self) -> String {
        let (Some(delivered), Some(withheld)) = (self.delivered.rate(), self.withheld.rate())
        else {
            return format!("no claim before {CLAIM_MATCHES} matches in each group");
        };
        if self.delivered.matches < CLAIM_MATCHES || self.withheld.matches < CLAIM_MATCHES {
            return format!("no claim before {CLAIM_MATCHES} matches in each group");
        }
        format!(
            "the failure came back after {:.0}% of delivered and {:.0}% of withheld matches",
            delivered * 100.0,
            withheld * 100.0
        )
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
            format!("delivered: {}", measured(self.delivered)),
            format!("withheld: {}", measured(self.withheld)),
            self.claim(),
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
                self.last_error.as_deref().unwrap_or("none")
            ),
        ];
        if self.waiting > 0 {
            lines.push(format!(
                "waiting: {} earlier lesson files are imported when this repository next opens",
                self.waiting
            ));
        }
        lines.extend(self.measured.iter().map(|entry| {
            format!(
                "  {} {:?} \"{}\": delivered {}; withheld {}",
                entry.id,
                entry.state,
                entry.cue,
                measured(entry.delivered),
                measured(entry.withheld)
            )
        }));
        lines.join("\n")
    }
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

type Clock = Box<dyn Fn() -> i64 + Send + Sync>;
type Draw = Box<dyn Fn(&str, &str) -> bool + Send + Sync>;

#[derive(Debug, Default, Eq, PartialEq)]
pub struct Restored {
    pub restored: usize,
    pub kept: Vec<PathBuf>,
    pub missed: Vec<(PathBuf, String)>,
}

pub struct Ledger {
    directory: PathBuf,
    clock: Clock,
    draw: Option<Draw>,
}

fn unavailable(error: impl std::fmt::Display) -> Error {
    Error::Unavailable(error.to_string())
}

impl Ledger {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
            clock: Box::new(|| chrono::Utc::now().timestamp_millis()),
            draw: None,
        }
    }

    pub fn with_clock(mut self, clock: impl Fn() -> i64 + Send + Sync + 'static) -> Self {
        self.clock = Box::new(clock);
        self
    }

    pub fn with_draw(mut self, draw: impl Fn(&str, &str) -> bool + Send + Sync + 'static) -> Self {
        self.draw = Some(Box::new(draw));
        self
    }

    fn read(&self) -> Result<Book, Error> {
        match fs::read(self.directory.join(BOOK)) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(unavailable),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Book::default()),
            Err(error) => Err(unavailable(error)),
        }
    }

    fn write(&self, book: &Book) -> io::Result<()> {
        let staging = self.directory.join(format!("{BOOK}.tmp"));
        let mut file = fs::File::create(&staging)?;
        file.write_all(&serde_json::to_vec(book)?)?;
        file.sync_all()?;
        fs::rename(staging, self.directory.join(BOOK))
    }

    fn update<T>(
        &self,
        mut change: impl FnMut(&mut Book, i64) -> Result<T, Error>,
    ) -> Result<T, Error> {
        fs::create_dir_all(&self.directory).map_err(unavailable)?;
        let lock = fs::File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.directory.join(LOCK))
            .map_err(unavailable)?;
        lock.lock().map_err(unavailable)?;
        let mut attempt = || {
            let mut book = self.read()?;
            let now = (self.clock)();
            if book.salt.is_empty() {
                book.salt = crate::platform::identifier("salt-").map_err(unavailable)?;
            }
            expire(&mut book, now);
            let value = change(&mut book, now)?;
            self.write(&book).map_err(unavailable)?;
            Ok::<_, Error>(value)
        };
        attempt().or_else(|_| attempt())
    }

    fn withhold(&self, salt: &str, session: &str, lesson: &str) -> bool {
        if let Some(draw) = &self.draw {
            return draw(session, lesson);
        }
        let digest = sha256(format!("{salt}\n{session}\n{lesson}"));
        u32::from_str_radix(&digest[..8], 16).is_ok_and(|value| value % WITHHELD_IN == 0)
    }

    pub fn record(&self, session: &str, draft: &Draft) -> Result<String, Error> {
        let error = draft.error.as_ref().map(|error| error.as_str().to_owned());
        let cue = line(&draft.cue, 240);
        let lesson = line(&draft.lesson, 600);
        if cue.is_empty() || lesson.is_empty() {
            return Err(Error::Invalid("a lesson needs a cue and a text".into()));
        }
        self.update(|book, now| {
            book.saved_ms = Some(now);
            if let Some(entry) = book.lessons.iter_mut().find(|entry| {
                if error.is_some() {
                    entry.error == error && entry.tool == draft.tool
                } else {
                    entry.error.is_none() && entry.cue == cue
                }
            }) {
                if entry.last_session != session {
                    entry.seen += 1;
                    entry.last_session = session.into();
                }
                entry.used_ms = now;
                if !entry.ineffective {
                    entry.state = State::Active;
                }
                return Ok(entry.id.clone());
            }
            self.make_room(book)?;
            let id = sha256(format!("{session}\n{now}\n{cue}\n{}", book.archived))[..16].to_owned();
            book.lessons.push(Entry {
                id: id.clone(),
                cue: cue.clone(),
                lesson: lesson.clone(),
                tool: draft.tool.clone(),
                error: error.clone(),
                path: draft.path.clone(),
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
        let evicted = book.lessons.split_off(CAPACITY - 1);
        let mut archive = fs::File::options()
            .append(true)
            .create(true)
            .open(self.directory.join(ARCHIVE))
            .map_err(unavailable)?;
        for entry in &evicted {
            let mut row = serde_json::to_vec(entry).map_err(unavailable)?;
            row.push(b'\n');
            archive.write_all(&row).map_err(unavailable)?;
        }
        archive.sync_all().map_err(unavailable)?;
        book.archived += evicted.len() as u64;
        Ok(())
    }

    pub fn offer(&self, event: &Event) -> Result<Vec<Lesson>, Error> {
        let session = session_key(event);
        let mut book = self.read()?;
        if let Some(failure) = &event.failure {
            let error = failure.error.as_str();
            let returns = book.open.iter().any(|open| {
                open.session == session
                    && !open.returned
                    && same(&open.tool, &open.error, event, error)
            });
            let repeats = book.lessons.iter().any(|entry| {
                !entry.ineffective
                    && entry.last_session != session
                    && same(&entry.tool, &entry.error, event, error)
            });
            if returns || repeats {
                book = self.update(|book, now| {
                    observe(book, event, &session, error, now);
                    Ok(book.clone())
                })?;
            }
        }
        let now = (self.clock)();
        expire(&mut book, now);
        let mut active: Vec<_> = book
            .lessons
            .iter()
            .filter(|entry| entry.state == State::Active)
            .collect();
        active.sort_by_key(|entry| {
            let same_error = event
                .failure
                .as_ref()
                .is_some_and(|failure| entry.error.as_deref() == Some(failure.error.as_str()));
            let same_path = entry.path.as_ref().is_some_and(|path| {
                event
                    .paths
                    .iter()
                    .any(|touched| touched.ends_with(path.as_str()))
            });
            Reverse((same_error, same_path, entry.seen, entry.used_ms))
        });
        Ok(active
            .into_iter()
            .map(|entry| Lesson {
                id: entry.id.clone(),
                revision: revision(entry),
                title: entry.cue.clone(),
                text: entry.lesson.clone(),
                tool: entry.tool.clone(),
                error: entry.error.as_deref().map(NormalizedError::from_stored),
                path: entry.path.clone(),
                withheld: book
                    .open
                    .iter()
                    .find(|open| open.session == session && open.lesson == entry.id)
                    .map_or_else(
                        || self.withhold(&book.salt, &session, &entry.id),
                        |open| open.withheld,
                    ),
            })
            .collect())
    }

    pub fn delivered(&self, event: &Event, deliveries: &[Delivery]) -> Result<(), Error> {
        if deliveries.is_empty() {
            return Ok(());
        }
        let session = session_key(event);
        self.update(|book, now| {
            for delivery in deliveries {
                if book
                    .open
                    .iter()
                    .any(|open| open.session == session && open.lesson == delivery.id)
                {
                    continue;
                }
                let Some(entry) = book
                    .lessons
                    .iter_mut()
                    .find(|entry| entry.id == delivery.id)
                else {
                    continue;
                };
                let error = event
                    .failure
                    .as_ref()
                    .map(|failure| failure.error.as_str().to_owned())
                    .filter(|error| signal::secretless(error))
                    .or_else(|| entry.error.clone());
                if error.is_some() {
                    let (arm, total) = if delivery.withheld {
                        (&mut entry.withheld, &mut book.withheld)
                    } else {
                        (&mut entry.delivered, &mut book.delivered)
                    };
                    arm.matches += 1;
                    total.matches += 1;
                }
                entry.used_ms = now;
                book.open.push(Open {
                    session: session.clone(),
                    lesson: delivery.id.clone(),
                    withheld: delivery.withheld,
                    returned: false,
                    tool: entry
                        .tool
                        .clone()
                        .or_else(|| event.failure.as_ref().map(|_| event.tool.clone())),
                    error,
                });
            }
            let excess = book.open.len().saturating_sub(OPEN_LIMIT);
            book.open.drain(..excess);
            Ok(())
        })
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

fn session_key(event: &Event) -> String {
    event
        .session
        .as_lossless()
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

fn same(tool: &Option<String>, error: &Option<String>, event: &Event, failed: &str) -> bool {
    error.as_deref() == Some(failed) && tool.as_ref().is_none_or(|tool| *tool == event.tool)
}

fn observe(book: &mut Book, event: &Event, session: &str, error: &str, now: i64) {
    for open in &mut book.open {
        if open.session != session || open.returned || !same(&open.tool, &open.error, event, error)
        {
            continue;
        }
        open.returned = true;
        let total = if open.withheld {
            &mut book.withheld
        } else {
            &mut book.delivered
        };
        total.returned += 1;
        let Some(entry) = book
            .lessons
            .iter_mut()
            .find(|entry| entry.id == open.lesson)
        else {
            continue;
        };
        if open.withheld {
            entry.withheld.returned += 1;
        } else {
            entry.delivered.returned += 1;
        }
    }
    for entry in &mut book.lessons {
        if entry.delivered.matches >= TRIAL_MATCHES
            && entry.delivered.returned * 2 > entry.delivered.matches
        {
            entry.ineffective = true;
            entry.state = State::Retired;
        }
        if !entry.ineffective
            && entry.last_session != session
            && same(&entry.tool, &entry.error, event, error)
        {
            entry.seen += 1;
            entry.last_session = session.into();
            entry.used_ms = now;
            entry.state = State::Active;
        }
    }
}

fn expire(book: &mut Book, now: i64) {
    for entry in &mut book.lessons {
        if now.saturating_sub(entry.used_ms) > IDLE_MS {
            entry.state = State::Retired;
        }
    }
}

fn revision(entry: &Entry) -> String {
    sha256(format!("{}\n{}", entry.cue, entry.lesson))[..16].to_owned()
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
