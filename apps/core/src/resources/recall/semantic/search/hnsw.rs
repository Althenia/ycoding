use super::{Error, Neighbor, Projection, SearchControl, Top, offer};
use std::collections::{BinaryHeap, HashSet};

const M: usize = 12;
const EF_BUILD: usize = 80;
const MAX_LAYERS: usize = 12;

struct Node {
    layers: Vec<Vec<usize>>,
}

#[derive(Default)]
pub(super) struct Graph {
    nodes: Vec<Node>,
    entry: usize,
}

fn level(key: &str) -> usize {
    let digest = ring::digest::digest(&ring::digest::SHA256, key.as_bytes());
    let mut bits = [0; 8];
    bits.copy_from_slice(&digest.as_ref()[..8]);
    (u64::from_le_bytes(bits).trailing_zeros() as usize / 4).min(MAX_LAYERS - 1)
}

fn degree(layer: usize) -> usize {
    if layer == 0 { M * 2 } else { M }
}

impl Graph {
    pub fn estimate<'a>(keys: impl Iterator<Item = &'a str>) -> usize {
        keys.map(|key| {
            std::mem::size_of::<Node>()
                + (0..=level(key))
                    .map(|layer| {
                        std::mem::size_of::<Vec<usize>>()
                            + std::mem::size_of::<usize>() * (degree(layer) + 1)
                    })
                    .sum::<usize>()
        })
        .sum()
    }

    pub fn build(matrix: &Projection, control: SearchControl<'_>) -> Result<Self, Error> {
        let mut graph = Self {
            nodes: Vec::with_capacity(matrix.rows.len()),
            entry: 0,
        };
        for (id, row) in matrix.rows.iter().enumerate() {
            if !control.active() {
                return Err(Error::Deadline);
            }
            let level = level(&row.key);
            let layers = (0..=level)
                .map(|layer| Vec::with_capacity(degree(layer) + 1))
                .collect();
            graph.nodes.push(Node { layers });
            if id == 0 {
                continue;
            }
            let query = matrix.vector(id);
            let max = graph.nodes[graph.entry].layers.len() - 1;
            let mut start = matrix.score(query, graph.entry);
            for layer in (level + 1..=max).rev() {
                start = graph
                    .descend(matrix, query, start, layer, control)
                    .ok_or(Error::Deadline)?;
            }
            for layer in (0..=max.min(level)).rev() {
                let mut candidates = graph
                    .explore(matrix, query, start, layer, EF_BUILD, control)
                    .ok_or(Error::Deadline)?;
                candidates.sort_unstable_by(|a, b| b.cmp(a));
                if let Some(&nearest) = candidates.first() {
                    start = nearest;
                }
                let mut selected = std::mem::take(&mut graph.nodes[id].layers[layer]);
                for neighbor in candidates {
                    if selected.iter().any(|&other| {
                        matrix.score(matrix.vector(neighbor.id), other).score > neighbor.score
                    }) {
                        continue;
                    }
                    selected.push(neighbor.id);
                    if selected.len() == degree(layer) {
                        break;
                    }
                }
                for &other in &selected {
                    let edges = &mut graph.nodes[other].layers[layer];
                    edges.push(id);
                    if edges.len() > degree(layer) {
                        let query = matrix.vector(other);
                        if let Some((index, _)) = edges
                            .iter()
                            .enumerate()
                            .min_by_key(|&(_, &candidate)| matrix.score(query, candidate))
                        {
                            edges.swap_remove(index);
                        }
                    }
                }
                graph.nodes[id].layers[layer] = selected;
            }
            if level > max {
                graph.entry = id;
            }
        }
        Ok(graph)
    }

    fn descend(
        &self,
        matrix: &Projection,
        query: &[f32],
        mut best: Neighbor,
        layer: usize,
        control: SearchControl<'_>,
    ) -> Option<Neighbor> {
        loop {
            if !control.active() {
                return None;
            }
            let before = best;
            for &id in &self.nodes[before.id].layers[layer] {
                best = best.max(matrix.score(query, id));
            }
            if best == before {
                return Some(best);
            }
        }
    }

    fn explore(
        &self,
        matrix: &Projection,
        query: &[f32],
        start: Neighbor,
        layer: usize,
        ef: usize,
        control: SearchControl<'_>,
    ) -> Option<Vec<Neighbor>> {
        let mut visited = HashSet::from([start.id]);
        let mut frontier = BinaryHeap::from([start]);
        let mut best = Top::new();
        offer(&mut best, start, ef);
        let visits = ef.saturating_mul(degree(layer)).min(self.nodes.len());
        while let Some(candidate) = frontier.pop() {
            if !control.active() {
                return None;
            }
            if best.len() == ef && best.peek().is_some_and(|worst| candidate < worst.0) {
                break;
            }
            for &id in &self.nodes[candidate.id].layers[layer] {
                if visited.len() >= visits {
                    break;
                }
                if !visited.insert(id) {
                    continue;
                }
                let hit = matrix.score(query, id);
                if best.len() < ef || best.peek().is_some_and(|worst| hit > worst.0) {
                    frontier.push(hit);
                    offer(&mut best, hit, ef);
                }
            }
        }
        Some(best.into_iter().map(|hit| hit.0).collect())
    }

    pub fn nearest(
        &self,
        matrix: &Projection,
        query: &[f32],
        limit: usize,
        control: SearchControl<'_>,
    ) -> Option<Vec<usize>> {
        if self.nodes.is_empty() || limit == 0 {
            return Some(Vec::new());
        }
        let mut entry = matrix.score(query, self.entry);
        for layer in (1..self.nodes[self.entry].layers.len()).rev() {
            entry = self.descend(matrix, query, entry, layer, control)?;
        }
        Some(
            self.explore(matrix, query, entry, 0, limit, control)?
                .into_iter()
                .map(|hit| hit.id)
                .collect(),
        )
    }
}
