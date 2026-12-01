// The command search uses the same score as the Bun frontend's fuzzysort 3.1.
// Adapted from fuzzysort under the MIT License (Copyright (c) 2018 Stephen Kamenar).
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

const MISS: f64 = f64::NEG_INFINITY;

pub(super) fn rank(
    query: &str,
    items: &[Vec<&str>],
    score_fn: impl Fn(usize, &[f64], f64) -> f64,
) -> Vec<usize> {
    let query = query.trim();
    if query.is_empty() {
        return (0..items.len()).collect();
    }
    let exact = lower(query);
    let mut words = Vec::new();
    if query.contains(' ') {
        for word in query.split_whitespace().map(lower) {
            if !words.contains(&word) {
                words.push(word);
            }
        }
    }
    let mut scored = Vec::new();
    for (index, keys) in items.iter().enumerate() {
        let mut best = vec![MISS; words.len().max(1)];
        let mut fields = Vec::with_capacity(keys.len());
        for key in keys {
            if key.is_empty() {
                fields.push(0.0);
                continue;
            }
            let target = Target::new(key);
            let raw = if words.is_empty() {
                let result = target.score(&exact).map_or(MISS, |(score, _)| score);
                record(&mut best[0], result);
                result
            } else {
                let (score, partial) = target.words(&words, &exact);
                for (value, score) in best.iter_mut().zip(partial) {
                    record(value, score);
                }
                score
            };
            fields.push(normalize(raw));
        }
        if best.contains(&MISS) {
            continue;
        }
        let score = score_fn(index, &fields, normalize(best.into_iter().sum()));
        if score > 0.0 {
            push(&mut scored, (score, index));
        }
    }
    let mut output = Vec::with_capacity(scored.len());
    while let Some(last) = scored.pop() {
        let best = if scored.is_empty() {
            last
        } else {
            let next = std::mem::replace(&mut scored[0], last);
            restore(&mut scored);
            next
        };
        output.push(best.1);
    }
    output.reverse();
    output
}

fn record(best: &mut f64, score: f64) {
    if score > -1000.0 && *best != MISS {
        *best = best.max((*best + score) / 4.0);
    }
    *best = best.max(score);
}

fn normalize(score: f64) -> f64 {
    if score == MISS {
        0.0
    } else {
        (((1.0 - score).powf(0.04307) - 1.0) * -2.0).exp()
    }
}

// Use the same heap ordering for equal scores as the Bun ranking.
fn push(heap: &mut Vec<(f64, usize)>, item: (f64, usize)) {
    let mut position = heap.len();
    heap.push(item);
    while position > 0 {
        let parent = (position - 1) / 2;
        if item.0 >= heap[parent].0 {
            break;
        }
        heap[position] = heap[parent];
        position = parent;
    }
    heap[position] = item;
}

fn restore(heap: &mut [(f64, usize)]) {
    let item = heap[0];
    let mut position = 0;
    while position * 2 + 1 < heap.len() {
        let left = position * 2 + 1;
        let child = if left + 1 < heap.len() && heap[left + 1].0 < heap[left].0 {
            left + 1
        } else {
            left
        };
        heap[position] = heap[child];
        position = child;
    }
    while position > 0 {
        let parent = (position - 1) / 2;
        if item.0 >= heap[parent].0 {
            break;
        }
        heap[position] = heap[parent];
        position = parent;
    }
    heap[position] = item;
}

fn spelling(text: &str) -> String {
    text.chars()
        .filter(|&unit| !matches!(unit, '\u{0300}'..='\u{036f}'))
        .map(nucleo_matcher::chars::normalize)
        .collect()
}

fn lower(text: &str) -> Vec<u16> {
    spelling(text).to_lowercase().encode_utf16().collect()
}

struct Target {
    lower: Vec<u16>,
    next: Vec<usize>,
}

impl Target {
    fn new(text: &str) -> Self {
        let spelling = spelling(text);
        let original = spelling.encode_utf16().collect::<Vec<_>>();
        let lower = spelling.to_lowercase().encode_utf16().collect::<Vec<_>>();
        let mut starts = Vec::new();
        let (mut previous_upper, mut previous_alphanumeric) = (false, false);
        for (position, &letter) in original.iter().enumerate() {
            let ascii = u8::try_from(letter).unwrap_or_default();
            let upper = ascii.is_ascii_uppercase();
            let alphanumeric = ascii.is_ascii_alphanumeric();
            if upper && !previous_upper || !previous_alphanumeric || !alphanumeric {
                starts.push(position);
            }
            previous_upper = upper;
            previous_alphanumeric = alphanumeric;
        }
        let mut next = vec![lower.len(); lower.len()];
        let mut nearest = lower.len();
        for (index, value) in next.iter_mut().enumerate().rev() {
            *value = nearest;
            if starts.last() == Some(&index) {
                nearest = index;
                starts.pop();
            }
        }
        Self { lower, next }
    }

    fn words(mut self, words: &[Vec<u16>], exact: &[u16]) -> (f64, Vec<f64>) {
        let full = self.score(exact).map_or(MISS, |(score, _)| score);
        let weight = words.len() as f64;
        let mut partial = vec![MISS; words.len()];
        let mut total = 0.0;
        let mut previous = 0usize;
        for (index, word) in words.iter().enumerate() {
            let Some((value, matched)) = self.score(word) else {
                continue;
            };
            let first = matched[0];
            partial[index] = value / weight;
            total += partial[index] - previous.saturating_sub(first) as f64 * 2.0;
            previous = first;
            if index + 1 < words.len() && matched.windows(2).all(|pair| pair[0] + 1 == pair[1]) {
                let last = matched[matched.len() - 1];
                let old = self.next[last];
                for position in (0..=last).rev() {
                    if self.next[position] != old {
                        break;
                    }
                    self.next[position] = last + 1;
                }
            }
        }
        if partial.iter().all(|&value| value == MISS) {
            return (MISS, partial);
        }
        if full > total {
            partial.fill(full / weight);
            total = full;
        }
        (total, partial)
    }

    fn score(&self, word: &[u16]) -> Option<(f64, Vec<usize>)> {
        if word.is_empty() {
            return None;
        }
        let mut simple = Vec::with_capacity(word.len());
        for (position, &letter) in self.lower.iter().enumerate() {
            if letter == word[simple.len()] {
                simple.push(position);
                if simple.len() == word.len() {
                    break;
                }
            }
        }
        if simple.len() != word.len() {
            return None;
        }

        let mut strict = Vec::with_capacity(word.len());
        let mut position = simple[0];
        if position > 0 {
            position = self.next[position - 1];
        }
        let mut backtracks = 0;
        while strict.len() < word.len() {
            if position >= self.lower.len() {
                let Some(last) = strict.pop() else { break };
                backtracks += 1;
                if backtracks > 200 {
                    break;
                }
                position = self.next[last];
            } else if self.lower[position] == word[strict.len()] {
                strict.push(position);
                position += 1;
            } else {
                position = self.next[position];
            }
        }
        let strict_match = strict.len() == word.len();
        let beginning = |index: usize| index == 0 || self.next[index - 1] == index;
        let mut substring = None;
        let mut substring_beginning = false;
        if word.len() > 1 {
            for (index, candidate) in self.lower.windows(word.len()).enumerate().skip(simple[0]) {
                if candidate == word {
                    substring.get_or_insert(index);
                    if beginning(index) {
                        substring = Some(index);
                        substring_beginning = true;
                        break;
                    }
                }
            }
        }
        let matched =
            if let Some(start) = substring.filter(|_| !strict_match || substring_beginning) {
                (start..start + word.len()).collect::<Vec<_>>()
            } else if strict_match {
                strict
            } else {
                simple
            };

        let mut breaks = 0.0;
        let mut score = 0.0;
        for pair in matched.windows(2).filter(|pair| pair[0] + 1 != pair[1]) {
            breaks += 1.0;
            score -= pair[1] as f64;
        }
        let distance = matched[matched.len() - 1] - matched[0] - (word.len() - 1);
        score -= (12.0 + distance as f64) * breaks + (matched[0] as f64).powi(2) * 0.2;
        if !strict_match {
            score *= 1000.0;
        } else {
            let beginnings = (0..self.lower.len())
                .filter(|&index| beginning(index))
                .count();
            if beginnings > 24 {
                score *= ((beginnings - 24) * 10) as f64;
            }
        }
        let extra = (self.lower.len() - word.len()) as f64 / 2.0;
        let bonus = 1.0 + (word.len() as f64).powi(2);
        score -= extra;
        if substring.is_some() {
            score /= bonus;
        }
        if substring_beginning {
            score /= bonus;
        }
        Some((score - extra, matched))
    }
}
