use super::{Error, SearchHit, Service, State, format::tokens, recall::Generation};
use crate::resources::discovery;
use crate::resources::recall::{
    SearchControl,
    candidate::{Candidate, Method, MethodScore, Query as RecallQuery, Reason},
    document::Kind,
    evidence::{whole_tag, words as terms},
    hybrid::Calibration,
    router::{Intent, SHORTLIST, strict_lookup},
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
    control: SearchControl<'_>,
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
    if !control.active() {
        return Err(Error::Unavailable);
    }
    let delivered = query
        .delivered
        .iter()
        .filter_map(|(_, revision)| revision.strip_prefix("sha256:"))
        .collect::<BTreeSet<_>>();
    let warned = generation
        .warnings
        .iter()
        .map(|w| w.id.as_str())
        .collect::<BTreeSet<_>>();
    let allowed = |id: &str| {
        generation.records.get(id).is_some_and(|record| {
            let summary = &record.concept.summary;
            !warned.contains(id)
                && summary.meta.status.current()
                && !summary.meta.stale(now)
                && summary.meta.superseded_by.is_none()
                && !delivered.contains(summary.digest.as_str())
        })
    };
    for piece in query.pieces {
        if !control.active() {
            return Err(Error::Unavailable);
        }
        let started = Instant::now();
        let settings = RecallQuery {
            text: piece.trim().to_owned(),
            limit: if query.automatic {
                query.limit.saturating_mul(4).clamp(50, 1000)
            } else {
                query.limit
            },
            ..request.clone()
        };
        let (result, excluded, plan) = if query.automatic {
            retriever.search_filtered(
                &settings,
                &Calibration {
                    pool: settings.limit,
                    ..Default::default()
                },
                Some(&allowed),
                control,
            )
        } else {
            retriever.search_filtered(
                &settings,
                &Calibration {
                    bm25_floor: 0.0,
                    ..Default::default()
                },
                None,
                control,
            )
        }
        .ok_or(Error::Unavailable)?;
        let route = if query.automatic {
            crate::observability::retrieval::Route::MemoryAuto
        } else {
            crate::observability::retrieval::Route::MemoryRanked
        };
        crate::observability::retrieval::ranked(started, route, &result);
        crate::observability::retrieval::routing(plan);
        if !query.automatic {
            ranked = result.candidates;
            break;
        }
        let words = terms(piece);
        let distinct = evidence.distinct_terms(&words, allowed);
        let explicit = exact(generation, piece);
        let single_code = strict_lookup(piece);
        let explicit_allowed = explicit.iter().any(|(id, _)| allowed(id));
        let certain = result.candidates.iter().any(|c| {
            matches!(
                c.reason,
                Reason::ExactId | Reason::ExactTitle | Reason::ExactIdentifier
            )
        });
        for candidate in excluded {
            if !warned.contains(candidate.id.as_str()) {
                keep(candidate);
            }
        }
        for candidate in result.candidates {
            if !control.active() {
                return Err(Error::Unavailable);
            }
            let direct = matches!(
                candidate.reason,
                Reason::ExactId | Reason::ExactTitle | Reason::ExactIdentifier
            );
            if (single_code || certain || explicit_allowed) && !direct {
                continue;
            }
            let semantic = matches!(candidate.method, Method::Semantic | Method::Rrf)
                && candidate.score(Method::Semantic).is_some_and(|score| {
                    score.score >= f64::from(Calibration::default().cosine_floor)
                });
            if direct
                || semantic
                || whole_tag(candidate.reason, &words)
                || evidence.strong_for(&candidate.id, &words, &distinct)
            {
                keep(candidate);
            }
        }
        let names = if single_code || certain || explicit_allowed {
            Vec::new()
        } else {
            evidence.named_for(piece, &distinct)
        };
        for (id, reason) in explicit
            .into_iter()
            .chain(names.into_iter().map(|id| (id.into(), Reason::ExactTag)))
        {
            if !control.active() {
                return Err(Error::Unavailable);
            }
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
                winning_chunk: None,
                decision: Some(ycoding_schema::recall::Decision::Exact),
                activation_rank: None,
                unranked_cosine: None,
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
            if warned.contains(candidate.id.as_str()) {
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
    let anchor = ranked
        .first()
        .filter(|first| {
            query.automatic
                && state.scope == super::Scope::Repository
                && Intent::classify(query.text) == Intent::Relationship
                && allowed(&first.id)
        })
        .and_then(|first| generation.records.get(&first.id));
    let mut out = Vec::new();
    for (position, candidate) in ranked.into_iter().enumerate() {
        if !control.active() {
            return Err(Error::Unavailable);
        }
        let Some(record) = generation.records.get(&candidate.id) else {
            continue;
        };
        if candidate.content_hash != record.entry.hash {
            continue;
        }
        if !generation.current(&state.root, &candidate.id) {
            return Err(Error::StaleContent);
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
        let linked_to_first = anchor.is_some_and(|first| {
            (1..SHORTLIST).contains(&position)
                && allowed(&candidate.id)
                && (first.edges.contains(&candidate.id) || record.edges.contains(&first.entry.id))
        });
        out.push(SearchHit {
            summary,
            score,
            snippet,
            automatic: query.automatic.then_some(candidate),
            linked_to_first,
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

#[cfg(test)]
mod routing_tests {
    use super::*;
    use crate::resources::memory::{Limits, Options, Repository, Scope, document_snapshot};
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    struct Snapshot(PathBuf);

    impl Drop for Snapshot {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn relationship_context_marks_only_existing_eligible_repository_hits() {
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/okf")
            .canonicalize()
            .unwrap();
        let scratch = std::env::temp_dir().join(crate::platform::identifier("okf-edges-").unwrap());
        fs::create_dir(&scratch).unwrap();
        let root = Snapshot(scratch.canonicalize().unwrap());
        let directory = root.0.join("workspace");
        let common_directory = directory.join(".git");
        fs::create_dir_all(&common_directory).unwrap();
        let service = Service::new(Options {
            directory: directory.clone(),
            home: root.0.clone(),
            data: root.0.join("data"),
            repository: Some(Repository {
                directory: directory.clone(),
                common_directory,
                worktrees: vec![directory],
            }),
            limits: Limits::default(),
        })
        .unwrap();
        let docs = document_snapshot(&source, Limits::default(), service.now()).unwrap();
        let doc = |id: &str| docs.iter().find(|doc| doc.id == id).unwrap();
        let text = &doc("cue-recall").fields.body;
        let section = &text[text.find("## Related Concepts").unwrap()..];
        let request = section.split("\n[^").next().unwrap().trim();
        assert_eq!(Intent::classify(request), Intent::Relationship);
        let repo = service.status(Scope::Repository).unwrap();
        let shared = service.status(Scope::Knowledge).unwrap();
        for state in [&repo, &shared] {
            fs::create_dir_all(&state.root).unwrap();
            for path in docs
                .iter()
                .map(|d| d.source.path.as_str())
                .chain(["index.md"])
            {
                fs::copy(source.join(path), state.root.join(path)).unwrap();
            }
        }
        let first = service
            .prompt_candidates(&repo, request, SHORTLIST, &[])
            .unwrap();
        let anchor = doc(&first.hits[0].summary.id);
        assert!(!first.hits[0].linked_to_first);
        let link = first
            .hits
            .iter()
            .find(|hit| hit.linked_to_first)
            .expect("expected a prepared link between matching OKF concepts");
        assert!(
            anchor.fields.relationships.contains(&link.summary.id)
                || doc(&link.summary.id)
                    .fields
                    .relationships
                    .contains(&anchor.id)
        );
        let denied = [(
            link.summary.id.clone(),
            format!("sha256:{}", link.summary.digest),
        )];
        let filtered = service
            .prompt_candidates(&repo, request, SHORTLIST, &denied)
            .unwrap();
        assert!(
            filtered
                .hits
                .iter()
                .all(|hit| hit.summary.id != link.summary.id || !hit.linked_to_first)
        );
        let one = service
            .prompt_candidates(&repo, &anchor.id, SHORTLIST, &[])
            .unwrap();
        assert_eq!(one.hits.len(), 1);
        assert_eq!(one.hits[0].summary.id, anchor.id);
        assert!(!one.hits[0].linked_to_first);
        let other = service
            .prompt_candidates(&shared, request, SHORTLIST, &[])
            .unwrap();
        assert!(!other.hits.is_empty());
        assert!(other.hits.iter().all(|hit| !hit.linked_to_first));
    }
}
