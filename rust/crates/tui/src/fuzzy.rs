const NEG: f64 = f64::NEG_INFINITY;

struct Prepared {
    lower: Vec<u16>,
    bitflags: u32,
    next_beginning: Vec<usize>,
}

struct Search {
    lower: Vec<u16>,
    bitflags: u32,
    contains_space: bool,
    spaces: Vec<Search>,
}

fn lower_info(text: &str) -> (Vec<u16>, u32, bool) {
    let lower = text.to_lowercase().encode_utf16().collect::<Vec<_>>();
    let mut bitflags = 0u32;
    let mut space = false;
    for &code in &lower {
        if code == 32 {
            space = true;
            continue;
        }
        let bit = match code {
            97..=122 => code - 97,
            48..=57 => 26,
            0..=127 => 30,
            _ => 31,
        };
        bitflags |= 1 << bit;
    }
    (lower, bitflags, space)
}

fn prepare(target: &str) -> Prepared {
    let (lower, bitflags, _) = lower_info(target);
    let units = target.encode_utf16().collect::<Vec<_>>();
    let mut beginnings = Vec::new();
    let (mut was_upper, mut was_alnum) = (false, false);
    for (i, &code) in units.iter().enumerate() {
        let upper = (65..=90).contains(&code);
        let alnum = upper || (97..=122).contains(&code) || (48..=57).contains(&code);
        if upper && !was_upper || !was_alnum || !alnum {
            beginnings.push(i);
        }
        was_upper = upper;
        was_alnum = alnum;
    }
    let len = units.len();
    let mut next = Vec::with_capacity(len);
    let mut at = 0;
    let mut last = beginnings.first().copied();
    for i in 0..len {
        if last.is_some_and(|b| b > i) {
            next.push(last.unwrap_or(len));
        } else {
            at += 1;
            last = beginnings.get(at).copied();
            next.push(last.unwrap_or(len));
        }
    }
    Prepared {
        lower,
        bitflags,
        next_beginning: next,
    }
}

fn prepare_search(search: &str) -> Search {
    let search = search.trim();
    let (lower, bitflags, contains_space) = lower_info(search);
    let mut spaces = Vec::new();
    if contains_space {
        let mut seen = Vec::<&str>::new();
        for part in search.split_whitespace() {
            if seen.contains(&part) {
                continue;
            }
            seen.push(part);
            let (lower, bitflags, _) = lower_info(part);
            spaces.push(Search {
                lower,
                bitflags,
                contains_space: false,
                spaces: Vec::new(),
            });
        }
    }
    Search {
        lower,
        bitflags,
        contains_space,
        spaces,
    }
}

struct Match {
    score: f64,
    indexes: Vec<usize>,
}

fn algorithm(
    search: &Search,
    target: &mut Prepared,
    allow_spaces: bool,
    partial: Option<&mut Vec<f64>>,
) -> Option<Match> {
    if !allow_spaces && search.contains_space {
        return algorithm_spaces(search, target, partial);
    }
    let s = &search.lower;
    let t = &target.lower;
    let (slen, tlen) = (s.len(), t.len());
    if slen == 0 {
        return None;
    }
    let mut simple = Vec::with_capacity(slen);
    let (mut si, mut ti) = (0, 0);
    loop {
        if t.get(ti) == Some(&s[si]) {
            simple.push(ti);
            si += 1;
            if si == slen {
                break;
            }
        }
        ti += 1;
        if ti >= tlen {
            return None;
        }
    }
    let next = &target.next_beginning;
    let mut strict = Vec::with_capacity(slen);
    let mut success_strict = false;
    si = 0;
    ti = if simple[0] == 0 {
        0
    } else {
        next[simple[0] - 1]
    };
    let mut backtrack = 0;
    if ti != tlen {
        loop {
            if ti >= tlen {
                if si == 0 {
                    break;
                }
                backtrack += 1;
                if backtrack > 200 {
                    break;
                }
                si -= 1;
                let last: usize = strict.pop().unwrap_or_default();
                ti = next[last];
            } else if s[si] == t[ti] {
                strict.push(ti);
                si += 1;
                if si == slen {
                    success_strict = true;
                    break;
                }
                ti += 1;
            } else {
                ti = next[ti];
            }
        }
    }
    let mut substring = if slen <= 1 {
        None
    } else {
        find(t, s, simple[0])
    };
    let mut substring_beginning = substring.is_some_and(|i| i == 0 || next[i - 1] == i);
    if let Some(index) = substring
        && !substring_beginning
    {
        let mut i = 0;
        while i < next.len() {
            if i > index && t.len() >= i + slen && t[i..i + slen] == s[..] {
                substring = Some(i);
                substring_beginning = true;
                break;
            }
            i = next[i];
        }
    }
    let score_of = |matches: &[usize]| {
        let mut score = 0.0;
        let mut groups = 0.0;
        for i in 1..slen {
            if matches[i] != matches[i - 1] + 1 {
                score -= matches[i] as f64;
                groups += 1.0;
            }
        }
        let unmatched = (matches[slen - 1] - matches[0]) as f64 - (slen - 1) as f64;
        score -= (12.0 + unmatched) * groups;
        if matches[0] != 0 {
            score -= (matches[0] * matches[0]) as f64 * 0.2;
        }
        if !success_strict {
            score *= 1000.0;
        } else {
            let mut unique = 1;
            let mut i = next.first().copied().unwrap_or(tlen);
            while i < tlen {
                unique += 1;
                i = next[i];
            }
            if unique > 24 {
                score *= ((unique - 24) * 10) as f64;
            }
        }
        let longer = (tlen as f64 - slen as f64) / 2.0;
        score -= longer;
        let bonus = 1.0 + (slen * slen) as f64;
        if substring.is_some() {
            score /= bonus;
        }
        if substring_beginning {
            score /= bonus;
        }
        score - longer
    };
    let best = if !success_strict {
        if let Some(index) = substring {
            (index..index + slen).collect()
        } else {
            simple
        }
    } else if substring_beginning {
        let index = substring.unwrap_or_default();
        (index..index + slen).collect()
    } else {
        strict
    };
    Some(Match {
        score: score_of(&best),
        indexes: best,
    })
}

fn find(haystack: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    (from..=haystack.len().checked_sub(needle.len())?)
        .find(|&i| haystack[i..i + needle.len()] == *needle)
}

fn algorithm_spaces(
    search: &Search,
    target: &mut Prepared,
    mut partial: Option<&mut Vec<f64>>,
) -> Option<Match> {
    let mut seen = Vec::<usize>::new();
    let mut score = 0.0;
    let count = search.spaces.len();
    let mut first_seen = 0usize;
    let mut changes = Vec::<(usize, usize)>::new();
    let mut any = false;
    if let Some(scores) = partial.as_deref_mut() {
        scores.clear();
        scores.resize(count, NEG);
    }
    let mut failed = false;
    for (i, part) in search.spaces.iter().enumerate() {
        let Some(result) = algorithm(part, target, false, None) else {
            if partial.is_some() {
                continue;
            }
            failed = true;
            break;
        };
        any = true;
        if i != count - 1 {
            let consecutive = result.indexes.windows(2).all(|w| w[1] == w[0] + 1);
            if consecutive {
                let begin = result.indexes[result.indexes.len() - 1] + 1;
                let replace = target.next_beginning[begin - 1];
                for j in (0..begin).rev() {
                    if target.next_beginning[j] != replace {
                        break;
                    }
                    target.next_beginning[j] = begin;
                    changes.push((j, replace));
                }
            }
        }
        score += result.score / count as f64;
        if let Some(scores) = partial.as_deref_mut() {
            scores[i] = result.score / count as f64;
        }
        if result.indexes[0] < first_seen {
            score -= ((first_seen - result.indexes[0]) * 2) as f64;
        }
        first_seen = result.indexes[0];
        for index in result.indexes {
            if !seen.contains(&index) {
                seen.push(index);
            }
        }
    }
    for (index, value) in changes.into_iter().rev() {
        target.next_beginning[index] = value;
    }
    if failed || (partial.is_some() && !any) {
        return None;
    }
    if let Some(whole) = algorithm(search, target, true, None)
        && whole.score > score
    {
        if let Some(scores) = partial {
            for value in scores.iter_mut() {
                *value = whole.score / count as f64;
            }
        }
        return Some(whole);
    }
    Some(Match {
        score,
        indexes: seen,
    })
}

fn normalize(score: f64) -> f64 {
    if score == NEG {
        return 0.0;
    }
    if score > 1.0 {
        return score;
    }
    std::f64::consts::E.powf(((-score + 1.0).powf(0.04307) - 1.0) * -2.0)
}

fn denormalize(score: f64) -> f64 {
    if score == 0.0 {
        return NEG;
    }
    if score > 1.0 {
        return score;
    }
    1.0 - (score.ln() / -2.0 + 1.0).powf(1.0 / 0.04307)
}

pub(crate) fn go(needle: &str, items: &[Vec<&str>], weights: &[f64]) -> Vec<usize> {
    rank(needle, items, |_, keys, _| {
        weights
            .iter()
            .zip(keys)
            .map(|(weight, score)| weight * score)
            .sum()
    })
}

pub(crate) fn rank(
    needle: &str,
    items: &[Vec<&str>],
    score_fn: impl Fn(usize, &[f64], f64) -> f64,
) -> Vec<usize> {
    let search = prepare_search(needle);
    if search.lower.is_empty() {
        return (0..items.len()).collect();
    }
    let mut heap = Heap::default();
    let mut partial = Vec::new();
    for (index, keys) in items.iter().enumerate() {
        let mut targets = keys
            .iter()
            .map(|key| (!key.is_empty()).then(|| prepare(key)))
            .collect::<Vec<_>>();
        let flags = targets
            .iter()
            .flatten()
            .fold(0, |acc, target| acc | target.bitflags);
        if search.bitflags & flags != search.bitflags {
            continue;
        }
        let mut best_spaces = vec![NEG; search.spaces.len()];
        let mut scores = Vec::with_capacity(targets.len());
        for target in &mut targets {
            let Some(target) = target else {
                scores.push(NEG);
                continue;
            };
            let result = algorithm(
                &search,
                target,
                false,
                search.contains_space.then_some(&mut partial),
            );
            let Some(result) = result else {
                scores.push(NEG);
                continue;
            };
            if search.contains_space {
                for (i, best) in best_spaces.iter_mut().enumerate() {
                    let value = partial.get(i).copied().unwrap_or(NEG);
                    if value > -1000.0 && *best > NEG {
                        let tmp = (*best + value) / 4.0;
                        if tmp > *best {
                            *best = tmp;
                        }
                    }
                    if value > *best {
                        *best = value;
                    }
                }
            }
            scores.push(result.score);
        }
        if search.contains_space {
            if best_spaces.contains(&NEG) {
                continue;
            }
        } else if scores.iter().all(|score| *score == NEG) {
            continue;
        }
        let combined = if search.contains_space {
            best_spaces.iter().sum::<f64>()
        } else {
            let mut combined = NEG;
            for score in &scores {
                if *score > -1000.0 && combined > NEG {
                    let tmp = (combined + score) / 4.0;
                    if tmp > combined {
                        combined = tmp;
                    }
                }
                if *score > combined {
                    combined = *score;
                }
            }
            combined
        };
        let normalized = scores
            .iter()
            .map(|score| normalize(*score))
            .collect::<Vec<_>>();
        let score = score_fn(index, &normalized, normalize(combined));
        if score == 0.0 {
            continue;
        }
        heap.add((denormalize(score), index));
    }
    let mut result = vec![0; heap.items.len()];
    for slot in (0..result.len()).rev() {
        result[slot] = heap.poll().map(|(_, index)| index).unwrap_or_default();
    }
    result
}

#[derive(Default)]
struct Heap {
    items: Vec<(f64, usize)>,
}

impl Heap {
    fn add(&mut self, item: (f64, usize)) {
        let mut at = self.items.len();
        self.items.push(item);
        while at > 0 {
            let parent = (at - 1) >> 1;
            if item.0 < self.items[parent].0 {
                self.items[at] = self.items[parent];
                at = parent;
            } else {
                break;
            }
        }
        self.items[at] = item;
    }

    fn poll(&mut self) -> Option<(f64, usize)> {
        if self.items.is_empty() {
            return None;
        }
        let top = self.items[0];
        let last = self.items.pop()?;
        let len = self.items.len();
        if len == 0 {
            return Some(top);
        }
        self.items[0] = last;
        let mut a = 0;
        let value = self.items[0];
        let mut c = 1;
        while c < len {
            let s = c + 1;
            a = c;
            if s < len && self.items[s].0 < self.items[c].0 {
                a = s;
            }
            self.items[(a - 1) >> 1] = self.items[a];
            c = 1 + (a << 1);
        }
        while a > 0 {
            let parent = (a - 1) >> 1;
            if value.0 < self.items[parent].0 {
                self.items[a] = self.items[parent];
                a = parent;
            } else {
                break;
            }
        }
        self.items[a] = value;
        Some(top)
    }
}

#[cfg(test)]
mod tests {
    use super::go;

    #[test]
    fn empty_query_keeps_order_and_misses_drop() {
        let items = vec![
            vec!["Switch model", "Agent", ""],
            vec!["Help", "System", ""],
        ];
        assert_eq!(go("", &items, &[2.0, 1.0, 1.0]), vec![0, 1]);
        assert_eq!(go("zzz", &items, &[2.0, 1.0, 1.0]), Vec::<usize>::new());
        assert_eq!(go("model", &items, &[2.0, 1.0, 1.0]), vec![0]);
    }
}
