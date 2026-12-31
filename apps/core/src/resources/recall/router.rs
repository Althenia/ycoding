use super::{
    candidate::{Candidate, Method, Query},
    evidence,
    hybrid::Calibration,
};
use std::time::{Duration, Instant};

pub const SHORTLIST: usize = 24;
pub const LOCAL_LIMIT: Duration = Duration::from_millis(5);
pub const LOCAL_REVISION: &str = "local-evidence-v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    Scaled,
    Routed,
}

impl Profile {
    pub fn revision(self) -> &'static str {
        match self {
            Self::Scaled => "scaled-v1",
            Self::Routed => "intent-v1",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intent {
    Explicit,
    Identifier,
    Path,
    Error,
    Natural,
    CrossLanguage,
    FollowUp,
    Relationship,
}

impl Intent {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Explicit => "explicit",
            Self::Identifier => "identifier",
            Self::Path => "path",
            Self::Error => "error",
            Self::Natural => "natural",
            Self::CrossLanguage => "cross-language",
            Self::FollowUp => "follow-up",
            Self::Relationship => "relationship",
        }
    }

    pub fn classify(text: &str) -> Self {
        let text = text.trim();
        if follow_up(text) {
            return Self::FollowUp;
        }
        let sample = &text[..text.floor_char_boundary(4096)];
        if text.len() == sample.len() && text.split_whitespace().count() == 1 {
            let token = text.trim_matches(['`', '\'', '"']);
            if token.strip_prefix('$').is_some_and(|s| {
                s.starts_with(|c: char| c.is_ascii_lowercase())
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
            }) {
                return Self::Explicit;
            }
            if token.contains(['/', '\\']) || source_file(token) {
                return Self::Path;
            }
            if error_code(token) {
                return Self::Error;
            }
            if token.contains("::")
                || token.contains('_')
                || token.bytes().all(|b| b.is_ascii_digit())
            {
                return Self::Identifier;
            }
        }
        let lower = sample.to_lowercase();
        if sample.split_whitespace().any(error_code)
            || [
                "error:",
                "error[",
                "failed to ",
                "panic",
                "exception",
                "not found",
                "denied",
                "timed out",
                "fatal:",
                "ข้อผิดพลาด",
            ]
            .iter()
            .any(|marker| lower.contains(marker))
        {
            return Self::Error;
        }
        if [
            "related to",
            "related concepts",
            "depends on",
            "depend on",
            "linked to",
            "links to",
            "relationship",
            "references to",
            "ความสัมพันธ์",
            "เกี่ยวข้อง",
        ]
        .iter()
        .any(|marker| lower.contains(marker))
        {
            return Self::Relationship;
        }
        if lower.contains(|c: char| ('\u{0e00}'..='\u{0e7f}').contains(&c))
            || lower
                .split_whitespace()
                .any(|word| matches!(word, "translate" | "thai"))
        {
            return Self::CrossLanguage;
        }
        Self::Natural
    }
}

fn error_code(token: &str) -> bool {
    token
        .strip_prefix('E')
        .is_some_and(|code| code.len() == 4 && code.bytes().all(|b| b.is_ascii_digit()))
}

fn source_file(text: &str) -> bool {
    text.rsplit_once('.')
        .is_some_and(|(_, ext)| matches!(ext, "ts" | "rs" | "js" | "py" | "cpp" | "tsx" | "go"))
}

pub(crate) fn strict_lookup(piece: &str) -> bool {
    piece.split_whitespace().count() == 1
        && (piece.contains("::") || piece.contains(['/', '\\']) || source_file(piece))
}

pub(crate) fn follow_up(task: &str) -> bool {
    let text = task.trim().trim_end_matches(['.', '!', '?']);
    if text.len() > 256
        || text.contains(['/', '\\', '_', ':', ';', '`'])
        || text.split_whitespace().count() > 12
    {
        return false;
    }
    let text = text.to_lowercase();
    matches!(
        text.as_str(),
        "continue"
            | "go on"
            | "go ahead"
            | "try again"
            | "keep going"
            | "same issue"
            | "same problem"
            | "ทำต่อ"
            | "ต่อเลย"
            | "ลองอีกครั้ง"
            | "ยังเหมือนเดิม"
    ) || text.starts_with("still ")
        || text.starts_with("it still ")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Exact,
    Lexical,
    Hybrid,
}

impl Route {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::Lexical => "lexical",
            Self::Hybrid => "hybrid",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Plan {
    pub intent: Intent,
    pub route: Route,
    pub scaled: Route,
    pub thresholds: Calibration,
}

pub(super) struct Lexical {
    pub exact: bool,
    pub direct: bool,
    pub unverified: bool,
    pub top: f64,
    pub second: f64,
    pub terms: usize,
    pub matched: usize,
}

impl Lexical {
    pub fn plan(&self, query: &Query, thresholds: Calibration, profile: Profile) -> Plan {
        let intent = Intent::classify(&query.text);
        let gated = thresholds.bm25_floor > 0.0;
        let verify = query.implicit && gated && (!self.exact || self.unverified);
        let scaled = if !verify && self.exact {
            Route::Exact
        } else if !verify && self.top >= thresholds.lexical_sufficient {
            Route::Lexical
        } else {
            Route::Hybrid
        };
        let route = if profile == Profile::Scaled || !gated || scaled != Route::Hybrid {
            scaled
        } else if self.direct && query.limit == 1 && query.budget == Default::default() {
            Route::Exact
        } else if !query.implicit
            && (strict_lookup(&query.text)
                || intent == Intent::Explicit
                || intent == Intent::Error
                    && self.terms >= 2
                    && self.terms == self.matched
                    && self.top >= thresholds.bm25_floor
                    && self.second < thresholds.bm25_floor)
        {
            Route::Lexical
        } else {
            scaled
        };
        Plan {
            intent,
            route,
            scaled,
            thresholds,
        }
    }
}

pub struct Terms(Vec<String>);

impl Terms {
    pub fn new(text: &str) -> Self {
        let mut terms = Vec::new();
        for word in evidence::words(&text[..text.floor_char_boundary(4096)]) {
            if !evidence::common(&word) && !terms.contains(&word) {
                terms.push(word);
                if terms.len() == u32::BITS as usize {
                    break;
                }
            }
        }
        Self(terms)
    }

    pub fn evidence(
        &self,
        candidate: &Candidate,
        title: &str,
        linked: bool,
        trusted: bool,
        tokens: usize,
    ) -> Evidence {
        let mut matched = 0;
        for term in evidence::words(&title[..title.floor_char_boundary(512)]) {
            if let Some(i) = self.0.iter().position(|word| word == &term) {
                matched |= 1 << i;
            }
        }
        Evidence {
            method: candidate.method,
            lexical: candidate.contribution(Method::Bm25).map(|s| s.score),
            cosine: candidate.contribution(Method::Semantic).map(|s| s.score),
            chunk: candidate.winning_chunk.clone(),
            matched,
            linked,
            trusted,
            tokens,
        }
    }
}

pub struct Evidence {
    method: Method,
    lexical: Option<f64>,
    cosine: Option<f64>,
    chunk: Option<String>,
    matched: u32,
    linked: bool,
    trusted: bool,
    tokens: usize,
}

impl Evidence {
    pub fn protected(&self) -> bool {
        matches!(self.method, Method::Explicit | Method::Cue | Method::Exact)
    }

    pub fn local(&self) -> bool {
        self.linked || self.cosine.is_some()
    }

    fn valid(&self) -> bool {
        self.tokens > 0
            && self.lexical.is_none_or(|s| s.is_finite() && s >= 0.0)
            && self
                .cosine
                .is_none_or(|s| (-1.0..=1.0).contains(&s) && self.chunk.is_some())
            && match self.method {
                Method::Bm25 => self.lexical.is_some(),
                Method::Semantic => self.cosine.is_some(),
                Method::Rrf => self.lexical.is_some() && self.cosine.is_some(),
                _ => true,
            }
    }

    fn close(&self, other: &Self) -> bool {
        let gates = Calibration::default();
        let lexical = self.lexical.zip(other.lexical).is_some_and(|(a, b)| {
            a.min(b) * gates.lexical_sufficient >= a.max(b) * gates.bm25_floor
        });
        let cosine = self.cosine.zip(other.cosine).is_some_and(|(a, b)| {
            (a - b).abs() <= f64::from(gates.cosine_floor - gates.semantic_confirm_floor)
        });
        lexical || cosine
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fallback {
    Timeout,
    Limit,
    Invalid,
    NoCompetition,
    Insufficient,
}

impl Fallback {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::Limit => "limit",
            Self::Invalid => "invalid",
            Self::NoCompetition => "no-competition",
            Self::Insufficient => "insufficient-evidence",
        }
    }
}

pub fn rerank(
    intent: Intent,
    choices: &[Evidence],
    token_budget: usize,
    max_items: usize,
    deadline: Instant,
) -> Result<Vec<usize>, Fallback> {
    if Instant::now() >= deadline {
        return Err(Fallback::Timeout);
    }
    if choices.len() > SHORTLIST {
        return Err(Fallback::Limit);
    }
    if choices.iter().any(|c| !c.valid()) {
        return Err(Fallback::Invalid);
    }
    if matches!(intent, Intent::Explicit | Intent::FollowUp) || !choices.iter().any(Evidence::local)
    {
        return Err(Fallback::Insufficient);
    }
    let mut places = max_items;
    let mut remaining = token_budget;
    let mut covered = 0;
    let mut seen = Vec::new();
    for c in choices.iter().filter(|c| c.protected()) {
        remaining = remaining.saturating_sub(c.tokens);
        places = places.saturating_sub(1);
        covered |= c.matched;
        if let Some(key) = &c.chunk {
            seen.push(key);
        }
    }
    let slots = choices
        .iter()
        .enumerate()
        .filter(|(_, c)| !c.protected() && c.tokens <= remaining)
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    if places == 0 || slots.len() < 2 {
        return Err(Fallback::NoCompetition);
    }
    let mut order = (0..choices.len()).collect::<Vec<_>>();
    for (i, &slot) in slots.iter().enumerate() {
        if Instant::now() >= deadline {
            return Err(Fallback::Timeout);
        }
        if places == 0 {
            break;
        }
        let first = &choices[order[slot]];
        let priority = |c: &Evidence| {
            (
                c.chunk.as_ref().is_none_or(|key| !seen.contains(&key)),
                intent == Intent::Relationship && c.linked,
                c.method == Method::Rrf,
                (c.matched & !covered).count_ones(),
                c.trusted,
                c.matched.count_ones(),
            )
        };
        let mut best = slot;
        for &next in &slots[i + 1..] {
            let candidate = &choices[order[next]];
            if !first.close(candidate) {
                break;
            }
            if candidate.tokens <= remaining
                && priority(candidate) > priority(&choices[order[best]])
            {
                best = next;
            }
        }
        if best != slot {
            let mut target = best;
            for &source in slots[i..].iter().rev().filter(|&&s| s < best) {
                order.swap(target, source);
                target = source;
            }
        }
        let selected = &choices[order[slot]];
        if selected.tokens <= remaining {
            remaining -= selected.tokens;
            places -= 1;
            covered |= selected.matched;
            if let Some(key) = &selected.chunk {
                seen.push(key);
            }
        }
    }
    if Instant::now() >= deadline {
        return Err(Fallback::Timeout);
    }
    if order.iter().copied().eq(0..choices.len()) {
        return Err(Fallback::Insufficient);
    }
    Ok(order)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routing_keeps_raw_identifiers_distinct_from_followups_and_language_intent() {
        for (text, expected) in [
            ("$audit", Intent::Explicit),
            ("Execution::wake", Intent::Identifier),
            ("data_date", Intent::Identifier),
            ("15", Intent::Identifier),
            ("apps/core/src/exec.rs", Intent::Path),
            ("not found", Intent::Error),
            ("Cue and Recall", Intent::Natural),
            ("ไม่บังคับ data_date", Intent::CrossLanguage),
            ("ลองอีกครั้ง", Intent::FollowUp),
            ("keep going", Intent::FollowUp),
            ("## Related Concepts", Intent::Relationship),
        ] {
            assert_eq!(Intent::classify(text), expected);
        }
        assert!(!follow_up("Execution::wake"));
        assert!(!strict_lookup("ไม่บังคับ data_date"));
        assert!(strict_lookup("apps/core/src/exec.rs"));
    }

    fn lexical(linked: bool) -> Evidence {
        Evidence {
            method: Method::Bm25,
            lexical: Some(Calibration::default().bm25_floor),
            cosine: None,
            chunk: None,
            matched: 0,
            linked,
            trusted: false,
            tokens: 1,
        }
    }

    #[test]
    fn a_bounded_ambiguous_order_is_a_permutation_with_pinned_exact_slots() {
        let mut choices = [
            lexical(false),
            lexical(false),
            lexical(false),
            lexical(true),
        ];
        choices[0].method = Method::Explicit;
        choices[2].method = Method::Exact;
        let rank = |choices: &[Evidence], tokens, deadline| {
            rerank(Intent::Relationship, choices, tokens, 3, deadline)
        };
        let later = Instant::now() + Duration::from_secs(1);
        assert_eq!(rank(&choices, 3, later).unwrap(), [0, 3, 2, 1]);
        assert_eq!(rank(&choices, 3, Instant::now()), Err(Fallback::Timeout));
        assert_eq!(rank(&choices, 2, later), Err(Fallback::NoCompetition));
        assert_eq!(
            rerank(Intent::Explicit, &choices, 3, 3, later),
            Err(Fallback::Insufficient)
        );
        choices[3].linked = false;
        assert_eq!(rank(&choices, 3, later), Err(Fallback::Insufficient));
        choices[3].linked = true;
        choices[1].lexical = Some(Calibration::default().lexical_sufficient * 2.0);
        assert_eq!(rank(&choices, 3, later), Err(Fallback::Insufficient));
        choices[1].method = Method::Rrf;
        assert_eq!(rank(&choices, 3, later), Err(Fallback::Invalid));
        let excessive = (0..=SHORTLIST).map(|_| lexical(true)).collect::<Vec<_>>();
        assert_eq!(rank(&excessive, 3, later), Err(Fallback::Limit));
    }
}
