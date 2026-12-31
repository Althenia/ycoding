use super::{Concept, Error, Service, State, Summary, format::sha256, okf};
use crate::resources::recall::event::{Event, NormalizedError};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

const SYMPTOM: &str = "x-ycoding-symptom";
const IDENTIFIER_CHARS: usize = 6;
const SYMPTOM_CHARS: usize = 8;
const USE_WINDOW_DAYS: i64 = 30;

pub struct EventHit {
    pub summary: Summary,
    pub content: String,
    pub tool_error: bool,
}

fn strings(concept: &Concept, key: &str) -> impl Iterator<Item = String> {
    okf::items(&concept.doc.yaml[key])
        .into_iter()
        .filter_map(okf::scalar)
        .map(|text| text.trim().to_owned())
}

fn identifiers(concept: &Concept) -> Vec<String> {
    let meta = &concept.summary.meta;
    meta.resource
        .iter()
        .cloned()
        .chain(meta.sources.iter().map(|source| source.resource.clone()))
        .chain(strings(concept, "identifiers"))
        .filter(|identifier| {
            identifier.chars().count() >= IDENTIFIER_CHARS
                && identifier
                    .chars()
                    .any(|character| !character.is_lowercase())
        })
        .collect()
}

fn names(text: &str, identifier: &str) -> bool {
    let inside = |character: char| character.is_alphanumeric() || character == '_';
    text.match_indices(identifier).any(|(at, _)| {
        !text[..at].chars().next_back().is_some_and(inside)
            && !text[at + identifier.len()..]
                .chars()
                .next()
                .is_some_and(inside)
    })
}

#[derive(Default)]
pub(super) struct Cues {
    identifiers: BTreeMap<String, BTreeSet<String>>,
    errors: BTreeMap<String, BTreeSet<String>>,
    phrases: BTreeMap<String, Vec<(String, String)>>,
}

fn tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|s| !s.is_empty())
}
impl Cues {
    pub fn add(&mut self, concept: &Concept) {
        let id = &concept.summary.id;
        for key in identifiers(concept) {
            let key = key
                .strip_prefix("repo:///")
                .unwrap_or(&key)
                .replace('\\', "/");
            self.identifiers
                .entry(key.clone())
                .or_default()
                .insert(id.clone());
            if let Some(first) = tokens(&key).next() {
                self.phrases
                    .entry(first.to_lowercase())
                    .or_default()
                    .push((key.clone(), id.clone()));
            }
        }
        for symptom in strings(concept, SYMPTOM) {
            if let Some(error) = NormalizedError::of(&symptom) {
                self.errors
                    .entry(error.as_str().into())
                    .or_default()
                    .insert(id.clone());
            }
            if symptom.chars().count() >= SYMPTOM_CHARS
                && let Some(first) = tokens(&symptom).next()
            {
                self.phrases
                    .entry(first.to_lowercase())
                    .or_default()
                    .push((symptom.to_lowercase(), id.clone()));
            }
        }
    }
    pub fn paths(&self, path: &str) -> BTreeSet<&str> {
        let path = path.replace('\\', "/");
        let mut hits = BTreeSet::new();
        for candidate in std::iter::once(path.as_str())
            .chain(path.match_indices('/').map(|(i, _)| &path[i + 1..]))
        {
            if let Some(ids) = self.identifiers.get(candidate) {
                hits.extend(ids.iter().map(String::as_str));
                break;
            }
        }
        hits
    }
    fn matches(&self, event: &Event) -> Vec<&str> {
        let touched = event
            .paths
            .iter()
            .flat_map(|path| self.paths(path))
            .collect::<BTreeSet<_>>();
        let Some(failure) = &event.failure else {
            return touched.into_iter().collect();
        };
        let mut matches = self
            .errors
            .get(failure.error.as_str())
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        let lower = failure.text.to_lowercase();
        for word in tokens(&lower).collect::<BTreeSet<_>>() {
            if let Some(phrases) = self.phrases.get(word) {
                for (phrase, id) in phrases {
                    if names(&failure.text, phrase) || names(&lower, phrase) {
                        matches.insert(id.as_str());
                    }
                }
            }
        }
        let mut ids = matches.into_iter().collect::<Vec<_>>();
        ids.sort_by_key(|id| !touched.contains(id));
        ids
    }
}
impl Service {
    pub fn revision_at(&self, state: &State) -> Result<String, Error> {
        self.projected(state, |generation, _| Ok(generation.revision(self.now())))
    }
    pub fn event_at(&self, state: &State, event: &Event) -> Result<Vec<EventHit>, Error> {
        Ok(self
            .events_at(state, std::slice::from_ref(event))?
            .pop()
            .unwrap_or_default())
    }
    pub fn events_at(&self, state: &State, events: &[Event]) -> Result<Vec<Vec<EventHit>>, Error> {
        if events.is_empty() {
            return Ok(Vec::new());
        }
        if events.len() > 256 {
            return Err(Error::TooLarge);
        }
        self.projected(state, |generation, work| {
            work.event_batches += 1;
            let now = self.now();
            let mut remaining = state.limits.max_bundle_bytes.min(2 * 1024 * 1024);
            let mut result = Vec::with_capacity(events.len());
            let mut verified = BTreeMap::new();
            for event in events {
                let mut hits = Vec::new();
                for id in generation.cues.matches(event) {
                    if hits.len() >= 8 || remaining == 0 {
                        break;
                    }
                    let Some(record) = generation.records.get(id) else {
                        continue;
                    };
                    let mut summary = record.concept.summary.clone();
                    summary.signals.stale = summary.meta.stale(now);
                    if summary.signals.stale
                        || !summary.meta.status.current()
                        || summary.meta.superseded_by.is_some()
                        || generation.warnings.iter().any(|w| w.id == id)
                    {
                        continue;
                    }
                    let Some(read) = verified
                        .entry(id)
                        .or_insert_with(|| self.read_at(state, id).ok())
                        .as_ref()
                    else {
                        continue;
                    };
                    if read.digest != summary.digest {
                        return Err(Error::StaleContent);
                    }
                    if read.content.len() > remaining {
                        continue;
                    }
                    remaining -= read.content.len();
                    hits.push(EventHit {
                        summary,
                        content: read.content.clone(),
                        tool_error: event.failure.is_some(),
                    });
                }
                result.push(hits);
            }
            if verified
                .keys()
                .any(|id| !generation.current(&state.root, id))
            {
                return Err(Error::StaleContent);
            }
            Ok(result)
        })
    }

    fn use_file(&self, state: &State) -> Result<PathBuf, Error> {
        let data = self
            .options
            .read()
            .map_err(|_| Error::Unavailable)?
            .data
            .clone();
        Ok(data.join("recall/used").join(format!(
            "{}.json",
            sha256(state.root.as_os_str().as_encoded_bytes())
        )))
    }

    fn uses(&self, state: &State) -> BTreeMap<String, i64> {
        self.use_file(state)
            .ok()
            .and_then(|path| super::read_bounded(&path, 1024 * 1024).ok())
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn recently_used(&self, state: &State) -> BTreeSet<String> {
        let since = self.now().timestamp() - USE_WINDOW_DAYS * 86_400;
        self.uses(state)
            .into_iter()
            .filter_map(|(id, at)| (at >= since).then_some(id))
            .collect()
    }

    pub fn mark_used(&self, state: &State, ids: &[String], text: &str) -> Result<(), Error> {
        self.require_current(state)?;
        static WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = WRITE.lock().map_err(|_| Error::Unavailable)?;
        let now = self.now().timestamp();
        let mut uses = self.uses(state);
        uses.retain(|_, at| *at >= now - USE_WINDOW_DAYS * 86_400 && *at <= now);
        let used = ids
            .iter()
            .filter(|id| uses.get(*id).is_none_or(|at| now - at >= 86_400))
            .filter(|id| {
                if names(text, id) {
                    return true;
                }
                self.read_at(state, id)
                    .ok()
                    .and_then(|read| super::format::parse(id, &read.content, self.now()).ok())
                    .is_some_and(|concept| {
                        identifiers(&concept)
                            .iter()
                            .any(|identifier| names(text, identifier))
                    })
            })
            .cloned()
            .collect::<Vec<_>>();
        if used.is_empty() {
            return Ok(());
        }
        crate::observability::retrieval::Work::Mention.record(used.len() as u64);
        uses.extend(used.into_iter().map(|id| (id, now)));
        while uses.len() > state.limits.max_concepts {
            if let Some(old) = uses
                .iter()
                .min_by_key(|(_, at)| **at)
                .map(|(id, _)| id.clone())
            {
                uses.remove(&old);
            }
        }
        let path = self.use_file(state)?;
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(path.parent().unwrap_or(&path))?;
            let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
            std::fs::write(&temporary, serde_json::to_vec(&uses)?)?;
            std::fs::rename(temporary, &path)
        };
        write().map_err(|_| Error::Unavailable)
    }
}
