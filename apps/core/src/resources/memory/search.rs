use super::{
    Concept, Error, Scope, SearchHit,
    format::{sha256, tokens},
    recall::Cache,
    retrieval,
};
use crate::resources::discovery;
use crate::resources::recall::{
    candidate::{Candidate, Method, MethodScore, Query as RecallQuery, Reason},
    document::{Document, Kind},
    evidence::{Evidence, whole_tag, words as terms},
    hybrid::Calibration,
    index::Entry,
};
use icu_properties::{
    CodePointMapData,
    props::{GeneralCategory, GeneralCategoryGroup},
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, hash_map::Entry as Slot},
    time::{Duration, Instant},
};

const SNIPPET_LENGTH: usize = 320;
const SNIPPET_LEAD: usize = 60;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Span {
    start: usize,
    end: usize,
}
pub(super) struct Query<'a> {
    pub text: &'a str,
    pub pieces: &'a [String],
    pub limit: usize,
    pub type_: Option<&'a str>,
    pub tag: Option<&'a str>,
}

pub(super) fn rank(
    cache: &mut Cache,
    cache_path: &std::path::Path,
    concepts: Vec<Concept>,
    scope: Scope,
    edges: &BTreeMap<String, BTreeSet<String>>,
    semantic: Option<std::sync::Arc<crate::resources::recall::semantic::Semantic>>,
    query: &Query<'_>,
) -> Result<Vec<SearchHit>, Error> {
    if concepts.is_empty() {
        return Ok(Vec::new());
    }
    let words = tokens(query.text)?;
    let matching = words.iter().cloned().collect::<BTreeSet<_>>();
    let documents: HashMap<&str, Document> = concepts
        .iter()
        .map(|c| {
            let mut document = retrieval::project(c, scope, edges.get(&c.summary.id));
            if !document.fields.relationships.is_empty() {
                document.source.content_hash = sha256(format!(
                    "{}\0{}",
                    document.source.content_hash,
                    document.fields.relationships.join("\0")
                ));
            }
            (c.summary.id.as_str(), document)
        })
        .collect();
    let manifest: Vec<Entry> = documents
        .values()
        .map(|d| Entry {
            scope: d.scope,
            kind: d.kind,
            id: d.id.clone(),
            hash: d.source.content_hash.clone(),
        })
        .collect();
    let retriever = cache.retriever(cache_path, semantic);
    let started = Instant::now();
    let sync = retriever.sync(
        &manifest,
        |entry| documents.get(entry.id.as_str()).cloned(),
        Instant::now() + Duration::from_secs(60),
    );
    crate::observability::retrieval::sync(started, false, sync.is_ok());
    sync.map_err(|_| Error::Unavailable)?;
    let request = RecallQuery {
        text: query.text.trim().to_owned(),
        kinds: vec![Kind::Concept],
        tags: query
            .tag
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
            .into_iter()
            .collect(),
        types: query
            .type_
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
            .into_iter()
            .collect(),
        limit: query.limit,
        ..RecallQuery::default()
    };
    let started = Instant::now();
    let ranked = retriever.search_with(
        &request,
        &Calibration {
            bm25_floor: 0.0,
            ..Calibration::default()
        },
    );
    crate::observability::retrieval::ranked(
        started,
        crate::observability::retrieval::Route::MemoryRanked,
        &ranked,
    );
    let evidence = Evidence::new(documents.values());
    let mut automatic = HashMap::<String, Candidate>::new();
    let mut keep = |candidate: Candidate| match automatic.entry(candidate.id.clone()) {
        Slot::Vacant(entry) => {
            entry.insert(candidate);
        }
        Slot::Occupied(mut entry) => {
            if candidate.order(entry.get()).is_lt() {
                entry.insert(candidate);
            }
        }
    };
    for piece in query.pieces {
        let started = Instant::now();
        let result = retriever.search(&RecallQuery {
            text: piece.trim().to_owned(),
            limit: 50,
            ..request.clone()
        });
        crate::observability::retrieval::ranked(
            started,
            crate::observability::retrieval::Route::MemoryAuto,
            &result,
        );
        let words = terms(piece);
        for candidate in result.candidates {
            let certain = matches!(
                candidate.reason,
                Reason::ExactId | Reason::ExactTitle | Reason::ExactIdentifier
            ) || matches!(candidate.method, Method::Semantic | Method::Rrf);
            if certain
                || whole_tag(candidate.reason, &words)
                || evidence.strong(&candidate.id, &words)
            {
                keep(candidate);
            }
        }
        for id in evidence.named(piece) {
            let Some(document) = documents.get(id) else {
                continue;
            };
            if !(request.types.is_empty() || request.types.contains(&document.fields.doc_type))
                || !request
                    .tags
                    .iter()
                    .all(|tag| document.fields.tags.contains(tag))
            {
                continue;
            }
            keep(Candidate {
                id: id.to_owned(),
                kind: document.kind,
                scope: document.scope,
                content_hash: document.source.content_hash.clone(),
                bytes: 0,
                aliases: Vec::new(),
                method: Method::Exact,
                scores: vec![MethodScore {
                    method: Method::Exact,
                    score: 1.0,
                    rank: 0,
                }],
                reason: Reason::ExactTag,
            });
        }
    }
    let by_id: HashMap<&str, &Concept> = concepts
        .iter()
        .map(|c| (c.summary.id.as_str(), c))
        .collect();
    let score_of = |candidate: &Candidate| {
        [Method::Bm25, Method::Exact, candidate.method]
            .into_iter()
            .find_map(|method| candidate.score(method))
            .map_or(0.0, |score| score.score)
    };
    let listed = ranked
        .candidates
        .iter()
        .map(|candidate| candidate.id.as_str())
        .collect::<BTreeSet<_>>();
    let mut extra = automatic
        .values()
        .filter(|candidate| query.pieces.len() > 1 || !listed.contains(candidate.id.as_str()))
        .collect::<Vec<_>>();
    extra.sort_by(|a, b| a.order(b));
    let order = if query.pieces.len() > 1 && !extra.is_empty() {
        extra.truncate(query.limit);
        extra
    } else {
        ranked.candidates.iter().chain(extra).collect()
    };
    order
        .into_iter()
        .filter_map(|candidate| {
            let concept = by_id.get(candidate.id.as_str())?;
            Some((
                concept,
                score_of(candidate),
                automatic.get(&candidate.id).cloned(),
            ))
        })
        .map(|(concept, score, automatic)| {
            Ok(SearchHit {
                summary: concept.summary.clone(),
                score,
                snippet: snippet(&concept.body, &matching)?,
                automatic,
            })
        })
        .collect()
}

fn snippet(body: &str, terms: &BTreeSet<String>) -> Result<ycoding_schema::LosslessString, Error> {
    let units = body.encode_utf16().collect::<Vec<_>>();
    let words = tokens(body)?;
    let in_body = words.iter().any(|token| terms.contains(token));
    let mut spans = Vec::new();
    let mut found: Option<Span> = None;
    for span in token_spans(body) {
        if in_body
            && found.is_none()
            && words
                .get(spans.len())
                .is_some_and(|word| terms.contains(word))
        {
            found = Some(span);
        }
        spans.push(span);
        if (found.is_some() || !in_body)
            && span.start >= found.map_or(0, |found| found.start) + SNIPPET_LENGTH
        {
            break;
        }
    }
    let lead = found
        .map_or(0, |found| found.start)
        .saturating_sub(SNIPPET_LEAD);
    let start = code_point_start(
        &units,
        spans
            .iter()
            .find(|span| span.start < lead && lead < span.end)
            .map_or(lead, |span| span.end),
    );
    let limit = units.len().min(start + SNIPPET_LENGTH);
    let cut = spans
        .iter()
        .find(|span| span.start < limit && limit < span.end);
    let end = code_point_end(
        &units,
        match cut {
            Some(cut) if Some(*cut) != found && cut.start > start => cut.start,
            _ => limit,
        },
    );
    let slice = units.get(start..end).unwrap_or_default();
    let whitespace =
        |unit: &u16| char::from_u32(u32::from(*unit)).is_some_and(discovery::whitespace);
    let first = slice
        .iter()
        .position(|unit| !whitespace(unit))
        .unwrap_or(slice.len());
    let last = slice
        .iter()
        .rposition(|unit| !whitespace(unit))
        .map_or(first, |index| index + 1);
    Ok(ycoding_schema::LosslessString::from_utf16(
        slice[first..last].to_vec(),
    ))
}

fn token_spans(text: &str) -> Vec<Span> {
    let categories = CodePointMapData::<GeneralCategory>::new();
    let is_mark = |ch: char| GeneralCategoryGroup::Mark.contains(categories.get(ch));
    let is_word = |ch: char| {
        ch == '_'
            || GeneralCategoryGroup::Letter.contains(categories.get(ch))
            || GeneralCategoryGroup::Number.contains(categories.get(ch))
    };
    let normalizer = icu_normalizer::ComposingNormalizerBorrowed::new_nfc();
    let mut spans = Vec::new();
    let mut start: Option<usize> = None;
    let mut chars = text.chars().peekable();
    let mut offset = 0;
    while let Some(first) = chars.next() {
        let mut cluster = String::from(first);
        let mut length = first.len_utf16();
        while let Some(mark) = chars.next_if(|ch| is_mark(*ch)) {
            cluster.push(mark);
            length += mark.len_utf16();
        }
        let index = offset;
        offset += length;
        let lowered = cluster.to_lowercase();
        let normalized = normalizer.normalize(&lowered);
        if !normalized.chars().next().is_some_and(is_word) {
            if let Some(begin) = start.take() {
                spans.push(Span {
                    start: begin,
                    end: index,
                });
            }
            continue;
        }
        let begin = *start.get_or_insert(index);
        if normalized.chars().any(|ch| !is_word(ch)) {
            spans.push(Span {
                start: begin,
                end: offset,
            });
            start = None;
        }
    }
    if let Some(begin) = start {
        spans.push(Span {
            start: begin,
            end: offset,
        });
    }
    spans
}

fn code_point_start(units: &[u16], index: usize) -> usize {
    if index > 0
        && units
            .get(index)
            .is_some_and(|unit| (0xdc00..=0xdfff).contains(unit))
        && units
            .get(index - 1)
            .is_some_and(|unit| (0xd800..=0xdbff).contains(unit))
    {
        index + 1
    } else {
        index
    }
}

fn code_point_end(units: &[u16], index: usize) -> usize {
    if index > 0
        && units
            .get(index - 1)
            .is_some_and(|unit| (0xd800..=0xdbff).contains(unit))
        && units
            .get(index)
            .is_some_and(|unit| (0xdc00..=0xdfff).contains(unit))
    {
        index - 1
    } else {
        index
    }
}
