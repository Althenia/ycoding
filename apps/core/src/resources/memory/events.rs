use super::{Concept, Error, Service, State, Summary, bundle::scan, format::sha256, okf};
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

fn touches(event: &Event, identifier: &str) -> bool {
    event.paths.iter().any(|path| {
        path == identifier
            || path
                .strip_suffix(identifier)
                .is_some_and(|prefix| prefix.ends_with('/'))
    })
}

impl Service {
    pub fn revision_at(&self, state: &State) -> Result<String, Error> {
        self.require_current(state)?;
        let mut concepts = scan(state, self.now())?
            .concepts
            .into_iter()
            .map(|concept| format!("{}:{}", concept.summary.id, concept.summary.digest))
            .collect::<Vec<_>>();
        concepts.sort_unstable();
        Ok(sha256(concepts.join("\n")))
    }

    pub fn event_at(&self, state: &State, event: &Event) -> Result<Vec<EventHit>, Error> {
        self.require_current(state)?;
        let bundle = scan(state, self.now())?;
        let used = self.recently_used(state);
        let flagged = bundle
            .warnings
            .iter()
            .map(|warning| warning.id.as_str())
            .collect::<BTreeSet<_>>();
        let mut hits = bundle
            .concepts
            .iter()
            .filter(|concept| {
                let summary = &concept.summary;
                !flagged.contains(summary.id.as_str())
                    && !summary.signals.stale
                    && !matches!(summary.meta.status, okf::Status::Deprecated)
                    && summary.meta.superseded_by.is_none()
            })
            .filter_map(|concept| {
                let identifiers = identifiers(concept);
                let same_path = identifiers
                    .iter()
                    .any(|identifier| touches(event, identifier));
                let tool_error = match &event.failure {
                    Some(failure) => {
                        let lower = failure.text.to_lowercase();
                        let symptom = strings(concept, SYMPTOM).any(|symptom| {
                            NormalizedError::of(&symptom).as_ref() == Some(&failure.error)
                                || (symptom.chars().count() >= SYMPTOM_CHARS
                                    && lower.contains(&symptom.to_lowercase()))
                        });
                        let named = identifiers
                            .iter()
                            .any(|identifier| names(&failure.text, identifier));
                        if !(symptom || named) {
                            return None;
                        }
                        true
                    }
                    None if same_path => false,
                    None => return None,
                };
                Some((
                    same_path,
                    EventHit {
                        summary: concept.summary.clone(),
                        content: concept.content.clone(),
                        tool_error,
                    },
                ))
            })
            .collect::<Vec<_>>();
        hits.sort_by(|(a_path, a), (b_path, b)| {
            b_path
                .cmp(a_path)
                .then_with(|| {
                    used.contains(&b.summary.id)
                        .cmp(&used.contains(&a.summary.id))
                })
                .then_with(|| a.summary.id.cmp(&b.summary.id))
        });
        Ok(hits.into_iter().map(|(_, hit)| hit).collect())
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
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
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
        let now = self.now().timestamp();
        let mut uses = self.uses(state);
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
        uses.extend(used.into_iter().map(|id| (id, now)));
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
