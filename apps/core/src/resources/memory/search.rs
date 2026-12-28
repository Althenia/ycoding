use super::{Error, SearchHit, Service, State, format::tokens, recall::Generation};
use crate::resources::discovery;
use crate::resources::recall::{
    candidate::{Candidate, Method, MethodScore, Query as RecallQuery, Reason},
    document::Kind,
    evidence::{whole_tag, words as terms},
    hybrid::Calibration,
};
use icu_properties::{
    CodePointMapData,
    props::{GeneralCategory, GeneralCategoryGroup},
};
use std::{
    collections::{BTreeSet, HashMap, hash_map::Entry as Slot},
    time::Instant,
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
    pub automatic: bool,
    pub delivered: &'a [(String, String)],
}

fn tier(candidate: &Candidate) -> u8 {
    match candidate.reason {
        Reason::ExactId => 0,
        Reason::ExactTitle | Reason::ExactIdentifier => 1,
        Reason::ExactTag => 2,
        Reason::BodyPhrase => 3,
        _ => 4,
    }
}
fn exact(generation: &Generation, piece: &str) -> Vec<(String, Reason)> {
    let mut found = Vec::new();
    for word in piece.split_whitespace().take(64) {
        let key = word.trim_matches(['`', '"', '\'', ',', ';', ')', '(', '[', ']', '!', '?']);
        if !key.contains(['/', '\\', '_']) && !key.contains("::") {
            continue;
        }
        if generation.records.contains_key(key) {
            found.push((key.to_owned(), Reason::ExactId));
            continue;
        }
        for id in generation.cues.paths(key) {
            found.push((id.to_owned(), Reason::ExactIdentifier));
        }
    }
    found
}

pub(super) fn rank(
    service: &Service,
    state: &State,
    generation: &Generation,
    query: &Query<'_>,
) -> Result<Vec<SearchHit>, Error> {
    if generation.records.is_empty() {
        return Ok(Vec::new());
    }
    let retriever = &generation.retriever;
    let evidence = &generation.evidence;
    let matching = if query.automatic {
        BTreeSet::new()
    } else {
        tokens(query.text)?.into_iter().collect()
    };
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

    let mut candidates = HashMap::<String, Candidate>::new();
    let mut ranked = Vec::new();
    let mut keep = |candidate: Candidate| match candidates.entry(candidate.id.clone()) {
        Slot::Vacant(entry) => {
            entry.insert(candidate);
        }
        Slot::Occupied(mut entry) => {
            let before = entry.get();
            if tier(&candidate) < tier(before)
                || tier(&candidate) == tier(before) && candidate.order(before).is_lt()
            {
                entry.insert(candidate);
            }
        }
    };
    let now = service.now();
    for piece in query.pieces {
        let started = Instant::now();
        let settings = RecallQuery {
            text: piece.trim().to_owned(),
            limit: if query.automatic {
                generation.records.len().min(1000)
            } else {
                query.limit
            },
            ..request.clone()
        };
        let result = if query.automatic {
            retriever.search_with(
                &settings,
                &Calibration {
                    pool: generation.records.len().clamp(50, 1000),
                    ..Default::default()
                },
            )
        } else {
            retriever.search_with(
                &settings,
                &Calibration {
                    bm25_floor: 0.0,
                    ..Default::default()
                },
            )
        };
        let route = if query.automatic {
            crate::observability::retrieval::Route::MemoryAuto
        } else {
            crate::observability::retrieval::Route::MemoryRanked
        };
        crate::observability::retrieval::ranked(started, route, &result);
        if !query.automatic {
            ranked = result.candidates;
            break;
        }
        let words = terms(piece);
        let explicit = exact(generation, piece);
        let single_code = piece.split_whitespace().count() == 1
            && (piece.contains("::")
                || piece.contains(['/', '\\'])
                || piece.rsplit_once('.').is_some_and(|(_, ext)| {
                    matches!(ext, "ts" | "rs" | "js" | "py" | "cpp" | "tsx" | "go")
                }));
        let certain = result.candidates.iter().any(|c| {
            matches!(
                c.reason,
                Reason::ExactId | Reason::ExactTitle | Reason::ExactIdentifier
            )
        });
        for candidate in result.candidates {
            let direct = matches!(
                candidate.reason,
                Reason::ExactId | Reason::ExactTitle | Reason::ExactIdentifier
            );
            if (single_code || certain || !explicit.is_empty()) && !direct {
                continue;
            }
            let semantic = matches!(candidate.method, Method::Semantic | Method::Rrf)
                && candidate.score(Method::Semantic).is_some_and(|score| {
                    score.score >= f64::from(Calibration::default().cosine_floor)
                });
            if direct
                || semantic
                || whole_tag(candidate.reason, &words)
                || evidence.strong(&candidate.id, &words)
            {
                keep(candidate);
            }
        }
        let names = if single_code || certain || !explicit.is_empty() {
            Vec::new()
        } else {
            evidence.named(piece)
        };
        for (id, reason) in explicit
            .into_iter()
            .chain(names.into_iter().map(|id| (id.into(), Reason::ExactTag)))
        {
            let Some(record) = generation.records.get(&id) else {
                continue;
            };
            keep(Candidate {
                id,
                kind: record.entry.kind,
                scope: record.entry.scope,
                content_hash: record.entry.hash.clone(),
                bytes: 0,
                aliases: Vec::new(),
                method: Method::Exact,
                scores: vec![MethodScore {
                    method: Method::Exact,
                    score: 1.0,
                    rank: 0,
                }],
                reason,
            });
        }
    }
    if query.automatic {
        ranked = candidates.into_values().collect();
        let delivered = query
            .delivered
            .iter()
            .filter_map(|(_, revision)| revision.strip_prefix("sha256:"))
            .collect::<BTreeSet<_>>();
        ranked.sort_by(|a, b| tier(a).cmp(&tier(b)).then_with(|| a.order(b)));
        let mut stale = Vec::new();
        let mut duplicate = Vec::new();
        let mut aliases = Vec::new();
        let mut unique = BTreeSet::<&str>::new();
        ranked.retain(|candidate| {
            let Some(record) = generation.records.get(&candidate.id) else {
                return false;
            };
            let summary = &record.concept.summary;
            if generation
                .warnings
                .iter()
                .any(|warning| warning.id == candidate.id)
            {
                return false;
            }
            if !summary.meta.status.current()
                || summary.meta.stale(now)
                || summary.meta.superseded_by.is_some()
            {
                if stale.len() < 16 {
                    stale.push(candidate.clone());
                }
                return false;
            }
            if delivered.contains(summary.digest.as_str()) {
                if duplicate.len() < 16 {
                    duplicate.push(candidate.clone());
                }
                return false;
            }
            if unique.contains(summary.digest.as_str()) {
                if aliases.len() < 24 {
                    aliases.push(candidate.clone());
                }
                return false;
            }
            if unique.len() >= query.limit {
                return false;
            }
            unique.insert(summary.digest.as_str());
            true
        });
        let spare = 64usize.saturating_sub(ranked.len());
        ranked.extend(
            aliases
                .into_iter()
                .chain(duplicate)
                .chain(stale)
                .take(spare),
        );
    }
    let mut out = Vec::new();
    for candidate in ranked {
        let Some(record) = generation.records.get(&candidate.id) else {
            continue;
        };
        if candidate.content_hash != record.entry.hash {
            continue;
        }
        let mut summary = record.concept.summary.clone();
        summary.signals.stale = summary.meta.stale(now);
        let snippet = if query.automatic {
            "".into()
        } else {
            let Ok(read) = service.read_at(state, &candidate.id) else {
                continue;
            };
            if read.digest != summary.digest {
                continue;
            }
            let super::okf::Split::Block { body, .. } = super::okf::split(&read.content) else {
                continue;
            };
            snippet(body, &matching)?
        };
        let score = [Method::Bm25, Method::Exact, candidate.method]
            .into_iter()
            .find_map(|method| candidate.score(method))
            .map_or(0.0, |score| score.score);
        out.push(SearchHit {
            summary,
            score,
            snippet,
            automatic: query.automatic.then_some(candidate),
        });
        if !query.automatic && out.len() >= query.limit {
            break;
        }
    }
    Ok(out)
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
