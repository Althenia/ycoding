use super::{
    Scope, experience,
    format::Concept,
    okf::{self, Deadline, Status, Trust},
};
use crate::resources::recall::document::{
    Document, Fields, Kind, Lifecycle, Scope as DocumentScope, Source, Status as DocumentStatus,
    Trust as DocumentTrust,
};
use std::collections::BTreeSet;

pub(super) fn scope(scope: Scope) -> DocumentScope {
    match scope {
        Scope::Repository => DocumentScope::Workspace,
        Scope::Knowledge => DocumentScope::Knowledge,
    }
}

fn status(status: &Status) -> DocumentStatus {
    match status {
        Status::Stable => DocumentStatus::Active,
        Status::Draft => DocumentStatus::Draft,
        Status::Deprecated => DocumentStatus::Deprecated,
        Status::Unknown(raw) if raw.eq_ignore_ascii_case("archived") => DocumentStatus::Archived,
        Status::Unknown(_) => DocumentStatus::Unknown,
    }
}

fn strings(concept: &Concept, key: &str) -> Vec<String> {
    okf::items(&concept.doc.yaml[key])
        .into_iter()
        .filter_map(okf::scalar)
        .filter(|text| !text.trim().is_empty())
        .collect()
}

fn pointer(id: &str, target: &str) -> String {
    match okf::resolve(&format!("{id}.md"), target) {
        okf::Target::Local(path) => path.trim_end_matches(".md").to_owned(),
        _ => target.to_owned(),
    }
}

pub(super) fn project(
    concept: &Concept,
    scope: Scope,
    outgoing: Option<&BTreeSet<String>>,
) -> Document {
    let summary = &concept.summary;
    let meta = &summary.meta;
    let signals = &summary.signals;
    let mut identifiers = meta.resource.iter().cloned().collect::<Vec<_>>();
    for source in &meta.sources {
        identifiers.extend(source.id.iter().cloned());
        identifiers.push(source.resource.clone());
    }
    identifiers.extend(strings(concept, "identifiers"));
    let mut keywords = strings(concept, "keywords");
    if experience::is(&meta.type_) {
        keywords.extend(strings(concept, experience::CUE));
        identifiers.extend(strings(concept, experience::HARNESS_CHANGE));
    }
    let mut relationships = outgoing
        .into_iter()
        .flatten()
        .cloned()
        .collect::<BTreeSet<_>>();
    relationships.extend(signals.replacement.iter().cloned());
    let stale_after = match &meta.stale_after {
        Deadline::Absent => None,
        Deadline::At(deadline) => Some(deadline.timestamp() - 1),
        Deadline::Malformed(_) => Some(i64::MIN),
    };
    Document {
        id: summary.id.clone(),
        kind: Kind::Concept,
        scope: self::scope(scope),
        source: Source {
            path: format!("{}.md", summary.id),
            revision: meta
                .content_time()
                .map_or_else(|| summary.digest.clone(), |at| at.to_rfc3339()),
            content_hash: summary.digest.clone(),
        },
        fields: Fields {
            doc_type: meta.type_.clone(),
            title: meta.title.clone().unwrap_or_else(|| summary.id.clone()),
            description: meta.description.clone().unwrap_or_default(),
            body: concept.body.clone(),
            tags: meta.tags.clone(),
            keywords,
            identifiers,
            relationships: relationships.into_iter().collect(),
        },
        lifecycle: Lifecycle {
            status: status(&meta.status),
            trust: if signals.trust == Trust::Unverified {
                DocumentTrust::Unverified
            } else {
                DocumentTrust::Verified
            },
            stale_after,
            superseded_by: (meta.status == Status::Deprecated)
                .then(|| {
                    signals.replacement.clone().or_else(|| {
                        meta.superseded_by
                            .as_deref()
                            .map(|target| pointer(&summary.id, target))
                    })
                })
                .flatten(),
            activation: None,
        },
    }
}

#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Passage {
    pub start: usize,
    pub end: usize,
    pub digest: String,
    pub chunk: String,
    pub headings: Vec<String>,
}

impl Passage {
    pub(crate) fn select(concept: &Concept, query: &str, winner: Option<&str>) -> Option<Self> {
        use crate::resources::recall::{analysis::normalize, evidence::words, markdown};
        let document = project(concept, Scope::Repository, None);
        let parsed = markdown::parse(&document);
        let query = normalize(query);
        let terms = words(&query).into_iter().collect::<BTreeSet<_>>();
        let base = concept.content.len().checked_sub(concept.body.len())?;
        if concept.content.get(base..)? != concept.body {
            return None;
        }
        let mut best = None;
        for chunk in parsed.chunks {
            if winner.is_some_and(|key| key != chunk.hash) {
                continue;
            }
            let Some(span) = chunk.section else { continue };
            let Some(heading) = chunk.heading_path.last() else {
                continue;
            };
            let text = concept.body.get(span.clone())?;
            let rest = concept.body.get(span.end..)?;
            let next = rest
                .lines()
                .next()
                .unwrap_or_default()
                .trim_start()
                .trim_start_matches('#')
                .trim();
            let next = normalize(next);
            let guarded = |heading: &str| {
                [
                    "caution",
                    "danger",
                    "warning",
                    "exceptions",
                    "exception",
                    "constraints",
                    "limitations",
                    "exclusions",
                    "prerequisites",
                    "requirements",
                    "safety",
                    "security",
                    "คำเตือน",
                    "ข้อจำกัด",
                    "ข้อยกเว้น",
                ]
                .iter()
                .any(|marker| heading.starts_with(marker))
            };
            if guarded(&next)
                || chunk.heading_path.len() > 1 && !next.is_empty() && rest.starts_with("###")
            {
                continue;
            }
            let heading = normalize(heading);
            let exact = heading == query;
            let overlap = |s: &str| {
                words(s)
                    .into_iter()
                    .filter(|w| terms.contains(w))
                    .collect::<BTreeSet<_>>()
                    .len()
            };
            let matched = overlap(text);
            if winner.is_none() && !exact && (matched < 2 || matched * 2 < terms.len()) {
                continue;
            }
            let rank = (exact, overlap(&heading), matched, overlap(&chunk.text));
            if best.as_ref().is_some_and(|(old, _)| *old >= rank) {
                continue;
            }
            best = Some((
                rank,
                Self {
                    start: base + span.start,
                    end: base + span.end,
                    chunk: chunk.hash,
                    digest: super::format::sha256(text),
                    headings: chunk.heading_path,
                },
            ));
        }
        best.map(|(_, passage)| passage)
    }

    pub(crate) fn resolve(&self, content: &str) -> Option<String> {
        let slice = content.get(self.start..self.end)?;
        (!slice.is_empty() && super::format::sha256(slice) == self.digest).then(|| slice.to_owned())
    }
}
