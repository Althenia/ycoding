mod hnsw;

use super::{Error, Scope, Semantic, cosine, micros, vectors::Matrix};
use crate::exec::{
    budgets::{AllocationLease, BudgetRegistry, CacheOwner},
    governor::Governor,
};
use crate::resources::recall::SearchControl;
use hnsw::Graph;
use std::{
    cmp::{Ordering, Reverse},
    collections::{BinaryHeap, HashMap, HashSet},
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

const MAX_OVERFETCH: usize = 512;
const BUILD_SLICE: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchMode {
    Exact,
    Hnsw,
    Quantized,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchFallback {
    Deadline,
    Stale,
    InvalidQuery,
    Restricted,
    Partial,
    Insufficient,
    Pressure,
}

#[derive(Debug)]
pub struct SearchResult {
    pub hits: Vec<(String, String, f32)>,
    pub used: SearchMode,
    pub fallback: Option<SearchFallback>,
    pub examined: usize,
    pub scoring_micros: u64,
}

#[derive(Clone, Copy, Debug)]
struct Neighbor {
    score: f32,
    id: usize,
}

impl PartialEq for Neighbor {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for Neighbor {}
impl Ord for Neighbor {
    fn cmp(&self, other: &Self) -> Ordering {
        self.score
            .total_cmp(&other.score)
            .then_with(|| other.id.cmp(&self.id))
    }
}
impl PartialOrd for Neighbor {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

type Top = BinaryHeap<Reverse<Neighbor>>;

fn offer(top: &mut Top, hit: Neighbor, limit: usize) {
    if top.len() < limit {
        top.push(Reverse(hit));
    } else if let Some(mut worst) = top.peek_mut()
        && hit > worst.0
    {
        *worst = Reverse(hit);
    }
}

struct Row {
    key: Arc<str>,
    offset: usize,
    documents: Vec<usize>,
}

struct Document {
    key: String,
    rows: Vec<usize>,
}

struct Projection {
    matrix: Arc<Matrix>,
    rows: Vec<Row>,
    documents: Vec<Document>,
}

impl Projection {
    fn score(&self, query: &[f32], id: usize) -> Neighbor {
        Neighbor {
            id,
            score: cosine(query, self.vector(id)),
        }
    }
    fn vector(&self, id: usize) -> &[f32] {
        self.matrix.row(self.rows[id].offset)
    }
}

enum Accelerator {
    Exact,
    Hnsw(Graph),
    Quantized(Vec<i8>),
}

pub struct SearchIndex {
    scope: Weak<Scope>,
    owner: u64,
    generation: u64,
    projection: Projection,
    accelerator: Accelerator,
    fallback: Option<SearchFallback>,
    bytes: usize,
    _lease: AllocationLease<'static>,
}

fn quantize(value: f32) -> i8 {
    (value.clamp(-1.0, 1.0) * 127.0).round() as i8
}

impl Semantic {
    pub fn prepare_search(&self, owner: u64, mode: SearchMode) -> Result<SearchIndex, Error> {
        if crate::exec::CorePool::current_core_id().is_some() {
            return Err(Error::Busy);
        }
        let started = Instant::now();
        let control = SearchControl::new(started + BUILD_SLICE, &|| false);
        let (generation, manifest) = control
            .lock(&self.scope.plan)
            .ok_or(Error::Deadline)?
            .manifest(owner)
            .ok_or_else(|| Error::Index("missing scoped vector generation".into()))?;
        let matrix = self.cache().pack().ok_or(Error::Busy)?;
        let mut ordered: Vec<_> = manifest.documents.iter().collect();
        ordered.sort_unstable_by_key(|entry| entry.0.as_str());
        let mut keys = Vec::new();
        let mut references = 0usize;
        let mut partial = false;
        for (_, (_, chunks)) in &ordered {
            if !control.active() {
                return Err(Error::Deadline);
            }
            partial |= chunks.is_empty();
            references += chunks.len();
            for hash in chunks {
                if let Some(offset) = matrix.offset(hash) {
                    keys.push((hash.clone(), offset));
                } else {
                    partial = true;
                }
            }
        }
        keys.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        keys.dedup_by(|a, b| a.0 == b.0);
        let entries = keys.len();
        let base = ordered.iter().map(|(key, _)| key.len() + 96).sum::<usize>()
            + entries * 128
            + references * 32;
        let mut fallback = None;
        let mut selected = mode;
        if mode != SearchMode::Exact {
            if partial {
                fallback = Some(SearchFallback::Partial);
            } else if entries == 0 {
                fallback = Some(SearchFallback::Insufficient);
            } else if !Governor::global().current().cache_regrowth_allowed {
                fallback = Some(SearchFallback::Pressure);
            }
            if fallback.is_some() {
                selected = SearchMode::Exact;
            }
        }
        let extra = match selected {
            SearchMode::Exact => 0,
            SearchMode::Hnsw => Graph::estimate(keys.iter().map(|(key, _)| key.as_ref())),
            SearchMode::Quantized => entries * matrix.dimensions,
        };
        let reserve = |bytes: usize| {
            BudgetRegistry::global().try_reserve(
                CacheOwner::PreparedQueries,
                bytes as u64,
                bytes as u64,
                false,
            )
        };
        let (lease, bytes) = match reserve(base + extra) {
            Ok(lease) => (lease, base + extra),
            Err(_) if selected != SearchMode::Exact => {
                selected = SearchMode::Exact;
                fallback = Some(SearchFallback::Pressure);
                (reserve(base).map_err(|_| Error::Busy)?, base)
            }
            Err(_) => return Err(Error::Busy),
        };
        let mut rows: Vec<_> = keys
            .into_iter()
            .map(|(key, offset)| Row {
                key,
                offset,
                documents: Vec::new(),
            })
            .collect();
        let mut documents = Vec::with_capacity(ordered.len());
        for (key, (_, hashes)) in ordered {
            if !control.active() {
                return Err(Error::Deadline);
            }
            let mut ids: Vec<usize> = hashes
                .iter()
                .filter_map(|hash| rows.binary_search_by(|row| row.key.cmp(hash)).ok())
                .collect();
            ids.sort_unstable();
            ids.dedup();
            for &id in &ids {
                rows[id].documents.push(documents.len());
            }
            documents.push(Document {
                key: key.clone(),
                rows: ids,
            });
        }
        let bytes = bytes + matrix.bytes;
        let projection = Projection {
            matrix,
            rows,
            documents,
        };
        let accelerator = match selected {
            SearchMode::Exact => Accelerator::Exact,
            SearchMode::Hnsw => Accelerator::Hnsw(Graph::build(&projection, control)?),
            SearchMode::Quantized => {
                let mut quantized = Vec::with_capacity(entries * projection.matrix.dimensions);
                for row in 0..entries {
                    if !control.active() {
                        return Err(Error::Deadline);
                    }
                    quantized.extend(projection.vector(row).iter().copied().map(quantize));
                }
                Accelerator::Quantized(quantized)
            }
        };
        let index = SearchIndex {
            scope: Arc::downgrade(&self.scope),
            owner,
            generation,
            projection,
            accelerator,
            fallback,
            bytes,
            _lease: lease,
        };
        if !index.current(control) || !control.active() {
            return Err(Error::Deadline);
        }
        Ok(index)
    }
}

impl SearchIndex {
    pub fn len(&self) -> usize {
        self.projection.rows.len()
    }
    pub fn is_empty(&self) -> bool {
        self.projection.rows.is_empty()
    }
    pub fn bytes(&self) -> usize {
        self.bytes
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn current(&self, control: SearchControl<'_>) -> bool {
        self.scope.upgrade().is_some_and(|scope| {
            control.lock(&scope.plan).is_some_and(|plan| {
                plan.manifest(self.owner)
                    .is_some_and(|(generation, _)| generation == self.generation)
                    && scope.cache.version() == self.projection.matrix.version
            })
        })
    }

    fn quantized(
        &self,
        query: &[f32],
        data: &[i8],
        limit: usize,
        control: SearchControl<'_>,
    ) -> Option<Vec<usize>> {
        let mut top = Top::new();
        let query = query.iter().copied().map(quantize).collect::<Vec<_>>();
        for (id, row) in data.chunks_exact(query.len()).enumerate() {
            if !control.active() {
                return None;
            }
            let score = query
                .iter()
                .zip(row)
                .map(|(&a, &b)| i32::from(a) * i32::from(b))
                .sum::<i32>();
            offer(
                &mut top,
                Neighbor {
                    id,
                    score: score as f32,
                },
                limit,
            );
        }
        Some(top.into_iter().map(|hit| hit.0.id).collect())
    }

    fn rank(
        &self,
        query: &[f32],
        eligible: &HashSet<&str>,
        shortlist: Option<&HashSet<usize>>,
        k: usize,
        control: SearchControl<'_>,
    ) -> (Vec<(String, String, f32)>, usize) {
        let mut top = Top::new();
        let mut examined = 0usize;
        let mut winners = HashMap::new();
        for (id, doc) in self.projection.documents.iter().enumerate() {
            if !control.active() {
                return (Vec::new(), examined);
            }
            if !eligible.contains(doc.key.as_str())
                || shortlist.is_some_and(|set| !set.contains(&id))
            {
                continue;
            }
            let mut best = None;
            for &row in &doc.rows {
                if examined.is_multiple_of(64) && !control.active() {
                    return (Vec::new(), examined);
                }
                best = best.max(Some(self.projection.score(query, row)));
                examined += 1;
            }
            if let Some(best) = best
                && best.score.is_finite()
            {
                let hit = Neighbor {
                    score: best.score,
                    id,
                };
                if top.len() == k
                    && let Some(worst) = top.peek()
                {
                    if worst.0 >= hit {
                        continue;
                    }
                    winners.remove(&worst.0.id);
                }
                offer(&mut top, hit, k);
                winners.insert(id, best.id);
            }
        }
        let hits = top
            .into_sorted_vec()
            .into_iter()
            .map(|Reverse(hit)| {
                let key = &self.projection.documents[hit.id].key;
                let row = &self.projection.rows[winners[&hit.id]];
                (key.clone(), row.key.to_string(), hit.score)
            })
            .collect();
        (hits, examined)
    }

    pub fn search<'a>(
        &self,
        query: &[f32],
        eligible: impl Iterator<Item = &'a str>,
        k: usize,
    ) -> SearchResult {
        self.search_until(query, eligible, k, SearchControl::default())
    }

    pub(super) fn search_until<'a>(
        &self,
        query: &[f32],
        eligible: impl Iterator<Item = &'a str>,
        k: usize,
        control: SearchControl<'_>,
    ) -> SearchResult {
        let started = Instant::now();
        let mut result = SearchResult {
            hits: Vec::new(),
            used: SearchMode::Exact,
            fallback: self.fallback,
            examined: 0,
            scoring_micros: 0,
        };
        let complete = self.evaluate(query, eligible, k, control, &mut result);
        if complete.is_none() || !control.active() {
            result.hits.clear();
            result.fallback = Some(SearchFallback::Deadline);
        }
        result.scoring_micros = micros(started.elapsed());
        result
    }

    fn evaluate<'a>(
        &self,
        query: &[f32],
        eligible: impl Iterator<Item = &'a str>,
        k: usize,
        control: SearchControl<'_>,
        result: &mut SearchResult,
    ) -> Option<()> {
        if !self.current(control) {
            result.fallback = Some(SearchFallback::Stale);
            return Some(());
        }
        if k == 0 || !super::vectors::valid_query(query, self.projection.matrix.dimensions) {
            result.fallback = Some(SearchFallback::InvalidQuery);
            return Some(());
        }
        let eligible: HashSet<_> = eligible
            .take_while(|_| control.active())
            .filter(|key| {
                self.projection
                    .documents
                    .binary_search_by(|doc| doc.key.as_str().cmp(key))
                    .is_ok()
            })
            .collect();
        if !control.active() {
            return None;
        }
        let all = eligible.len() == self.projection.documents.len();
        let limit = k.saturating_mul(4).clamp(32, MAX_OVERFETCH).min(self.len());
        let shortlist = if matches!(self.accelerator, Accelerator::Exact) {
            None
        } else if !all {
            result.fallback = Some(SearchFallback::Restricted);
            None
        } else if k > MAX_OVERFETCH {
            result.fallback = Some(SearchFallback::Insufficient);
            None
        } else if !Governor::global().current().cache_regrowth_allowed {
            result.fallback = Some(SearchFallback::Pressure);
            None
        } else {
            let rows = match &self.accelerator {
                Accelerator::Exact => Vec::new(),
                Accelerator::Hnsw(graph) => {
                    result.used = SearchMode::Hnsw;
                    graph.nearest(&self.projection, query, limit, control)?
                }
                Accelerator::Quantized(data) => {
                    result.used = SearchMode::Quantized;
                    self.quantized(query, data, limit, control)?
                }
            };
            let mut documents = HashSet::new();
            for row in rows {
                if !control.active() {
                    return None;
                }
                for &document in &self.projection.rows[row].documents {
                    documents.insert(document);
                    if documents.len() > MAX_OVERFETCH {
                        break;
                    }
                }
                if documents.len() > MAX_OVERFETCH {
                    break;
                }
            }
            if documents.len() > MAX_OVERFETCH
                || documents.len() < k.min(self.projection.documents.len())
            {
                result.fallback = Some(SearchFallback::Insufficient);
                result.used = SearchMode::Exact;
                None
            } else {
                Some(documents)
            }
        };
        (result.hits, result.examined) =
            self.rank(query, &eligible, shortlist.as_ref(), k, control);
        if !self.current(control) {
            result.hits.clear();
            result.fallback = Some(SearchFallback::Stale);
        }
        Some(())
    }
}
