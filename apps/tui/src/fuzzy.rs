use nucleo_matcher::{
    Config, Matcher, Utf32Str,
    pattern::{Atom, AtomKind, CaseMatching, Normalization},
};

mod bun;

pub(crate) fn command_rank(
    needle: &str,
    items: &[Vec<&str>],
    score_fn: impl Fn(usize, &[f64], f64) -> f64,
) -> Vec<usize> {
    bun::rank(needle, items, score_fn)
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
    let words = needle
        .split_whitespace()
        .map(|word| {
            Atom::new(
                word,
                CaseMatching::Ignore,
                Normalization::Smart,
                AtomKind::Fuzzy,
                false,
            )
        })
        .collect::<Vec<_>>();
    if words.is_empty() {
        return (0..items.len()).collect();
    }
    let mut matcher = Matcher::new(Config::DEFAULT);
    let mut buffer = Vec::new();
    let mut ranked = Vec::new();
    for (index, keys) in items.iter().enumerate() {
        let mut best = vec![None; words.len()];
        let mut scores = Vec::with_capacity(keys.len());
        for key in keys {
            let haystack = Utf32Str::new(key, &mut buffer);
            let mut total = 0.0;
            for (word, best) in words.iter().zip(&mut best) {
                if let Some(score) = word.score(haystack, &mut matcher) {
                    let score = f64::from(score) / (f64::from(score) + 100.0);
                    *best = Some(best.map_or(score, |current: f64| current.max(score)));
                    total += score;
                }
            }
            scores.push(total / words.len() as f64);
        }
        let Some(combined) = best.into_iter().sum::<Option<f64>>() else {
            continue;
        };
        let score = score_fn(index, &scores, combined / words.len() as f64);
        if score > 0.0 {
            ranked.push((score, index));
        }
    }
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    ranked.into_iter().map(|(_, index)| index).collect()
}

#[cfg(test)]
mod tests {
    use super::go;

    #[test]
    fn unicode_queries_rank_matches_and_keep_ties_in_input_order() {
        let items = vec![vec!["東京 parser"], vec!["東京 parser"], vec!["unrelated"]];
        assert_eq!(go("東京", &items, &[1.0]), vec![0, 1]);
        assert_eq!(go("とうきょう", &items, &[1.0]), Vec::<usize>::new());
    }

    #[test]
    fn words_can_match_across_separate_fields() {
        let items = vec![
            vec!["Switch model", "Agent"],
            vec!["Switch theme", "Appearance"],
            vec!["Agent", "Model"],
        ];
        assert_eq!(go("model agent", &items, &[2.0, 1.0]), vec![0, 2]);
    }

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
