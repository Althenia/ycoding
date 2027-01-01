use crate::preferences::{
    DEFAULT_ALIASES, alias_boundaries_match, is_filler_only, is_negated_wake, parse_aliases,
    validate_aliases,
};
use crate::speakers::is_valid_speaker_handle;
use crate::text::{clean_for_wake, is_word_char};
use serde::{Deserialize, Serialize};

const DEFAULT_FOLLOW_UP_WINDOW_MS: u64 = 8_000;

const THIRD_PERSON_VERBS: &[&str] = &[
    "asked",
    "installed",
    "mentioned",
    "about",
    "called",
    "using",
    "use",
    "named",
    "from",
    "saw",
    "told",
];

const GREETING_PREFIXES: &[&str] = &["hey", "hi", "hello", "สวัสดี", "คุณ", "เอ่อ", "อืม"];

const POLITE_PARTICLES: &[&str] = &["นะครับ", "นะคะ", "ครับ", "ค่ะ", "คะ", "นะ"];

const STOP_NEGATIONS: &[&str] = &[
    "อย่าหยุด",
    "ไม่ต้องหยุด",
    "อย่าเพิ่งหยุด",
    "don't stop",
    "dont stop",
    "do not stop",
    "keep going",
    "continue",
];

const THAI_STOP_PHRASES: &[&str] = &[
    "หยุดพูดก่อน",
    "หยุดพูด",
    "หยุดก่อน",
    "หยุด",
    "พอแล้ว",
    "เดี๋ยวก่อน",
    "เงียบก่อน",
    "ขอขัดหน่อย",
    "ขอแทรกหน่อย",
    "แป๊บนะ",
    "แป๊บนึง",
];

const ENGLISH_STOP_PHRASES: &[&str] = &[
    "stop speaking",
    "stop talking",
    "hold on",
    "wait a second",
    "stop",
    "wait",
    "cancel",
    "quiet",
    "pause",
];

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WakeConfig {
    pub aliases: String,
    pub addressed_only: bool,
    pub follow_up_window_ms: u64,
}

impl Default for WakeConfig {
    fn default() -> Self {
        Self {
            aliases: DEFAULT_ALIASES.into(),
            addressed_only: true,
            follow_up_window_ms: DEFAULT_FOLLOW_UP_WINDOW_MS,
        }
    }
}

impl WakeConfig {
    pub fn validate(&self) -> Result<(), &'static str> {
        validate_aliases(&self.aliases)
    }
}

#[derive(Clone, Debug)]
pub struct WakeInput<'a> {
    pub speaker: &'a str,
    pub text: &'a str,
    pub timestamp_ms: u64,
    pub is_speaking: bool,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeIgnoreReason {
    InvalidSpeaker,
    Empty,
    QuotedOrExcluded,
    Negated,
    BackgroundAcknowledgment,
    NotAddressed,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum WakeDecision {
    Addressed { speaker: String, has_request: bool },
    FollowUp { speaker: String },
    BargeIn { speaker: String },
    Acknowledgment { speaker: String },
    Ignored(WakeIgnoreReason),
}

#[derive(Clone, Debug)]
struct FollowUpState {
    speaker: String,
    started_at_ms: u64,
    expires_at_ms: u64,
}

#[derive(Clone, Debug)]
pub struct WakeDetector {
    config: WakeConfig,
    aliases: Vec<String>,
    follow_up: Option<FollowUpState>,
}

impl Default for WakeDetector {
    fn default() -> Self {
        let config = WakeConfig::default();
        let aliases = parse_aliases(&config.aliases);
        Self {
            config,
            aliases,
            follow_up: None,
        }
    }
}

impl WakeDetector {
    pub fn new(config: WakeConfig) -> Result<Self, &'static str> {
        config.validate()?;
        let aliases = parse_aliases(&config.aliases);
        Ok(Self {
            config,
            aliases,
            follow_up: None,
        })
    }

    pub fn evaluate(&mut self, input: WakeInput<'_>) -> WakeDecision {
        if !is_valid_speaker_handle(input.speaker) {
            return WakeDecision::Ignored(WakeIgnoreReason::InvalidSpeaker);
        }
        let clean = clean_for_wake(input.text);
        if clean.is_empty() || !clean.chars().any(is_word_char) {
            return WakeDecision::Ignored(WakeIgnoreReason::Empty);
        }

        if input.is_speaking {
            if is_barge_in_stop(&clean, &self.aliases) {
                self.follow_up = Some(FollowUpState {
                    speaker: input.speaker.to_owned(),
                    started_at_ms: input.timestamp_ms,
                    expires_at_ms: input
                        .timestamp_ms
                        .saturating_add(self.config.follow_up_window_ms),
                });
                return WakeDecision::BargeIn {
                    speaker: input.speaker.to_owned(),
                };
            }
            if is_filler_only(&clean) {
                return WakeDecision::Acknowledgment {
                    speaker: input.speaker.to_owned(),
                };
            }
        }

        if !self.aliases.is_empty() && is_negated_wake(&clean, &self.aliases) {
            return WakeDecision::Ignored(WakeIgnoreReason::Negated);
        }

        if let Some((start, end)) = find_alias_match(&clean, &self.aliases) {
            let has_request = has_request_content(&clean, start, end);
            self.follow_up = Some(FollowUpState {
                speaker: input.speaker.to_owned(),
                started_at_ms: input.timestamp_ms,
                expires_at_ms: input
                    .timestamp_ms
                    .saturating_add(self.config.follow_up_window_ms),
            });
            return WakeDecision::Addressed {
                speaker: input.speaker.to_owned(),
                has_request,
            };
        }

        if is_filler_only(&clean) {
            return WakeDecision::Ignored(WakeIgnoreReason::BackgroundAcknowledgment);
        }

        if self.config.follow_up_window_ms > 0
            && let Some(state) = &self.follow_up
            && state.speaker == input.speaker
            && input.timestamp_ms >= state.started_at_ms
            && input.timestamp_ms <= state.expires_at_ms
        {
            self.follow_up = Some(FollowUpState {
                speaker: input.speaker.to_owned(),
                started_at_ms: input.timestamp_ms,
                expires_at_ms: input
                    .timestamp_ms
                    .saturating_add(self.config.follow_up_window_ms),
            });
            return WakeDecision::FollowUp {
                speaker: input.speaker.to_owned(),
            };
        }

        if !self.config.addressed_only {
            return WakeDecision::Addressed {
                speaker: input.speaker.to_owned(),
                has_request: true,
            };
        }

        if mentions_any_alias_excluded(&clean, &self.aliases) {
            return WakeDecision::Ignored(WakeIgnoreReason::QuotedOrExcluded);
        }

        WakeDecision::Ignored(WakeIgnoreReason::NotAddressed)
    }

    pub fn reset_on_speaker_change(&mut self, next_speaker: &str) {
        if self
            .follow_up
            .as_ref()
            .is_some_and(|state| state.speaker != next_speaker)
        {
            self.follow_up = None;
        }
    }

    pub fn reset(&mut self) {
        self.follow_up = None;
    }
}

fn is_inside_quotes(clean: &str, start: usize, end: usize) -> bool {
    let mut in_double = false;
    let mut in_single = false;
    let mut in_backtick = false;
    let mut smart_double_depth = 0usize;
    let mut smart_single_depth = 0usize;
    let mut prev: Option<char> = None;

    for (idx, ch) in clean.char_indices() {
        if idx >= start && idx < end {
            return in_double
                || in_single
                || in_backtick
                || smart_double_depth > 0
                || smart_single_depth > 0;
        }
        match ch {
            '"' => in_double = !in_double,
            '`' => in_backtick = !in_backtick,
            '\u{201C}' => smart_double_depth += 1,
            '\u{201D}' => smart_double_depth = smart_double_depth.saturating_sub(1),
            '\u{2018}' => smart_single_depth += 1,
            '\u{2019}' => {
                if !prev.is_some_and(|p| p.is_ascii_alphanumeric()) {
                    smart_single_depth = smart_single_depth.saturating_sub(1);
                }
            }
            '\'' if !prev.is_some_and(|p| p.is_ascii_alphanumeric()) => {
                in_single = !in_single;
            }
            _ => {}
        }
        prev = Some(ch);
    }
    false
}

fn find_alias_match(clean: &str, aliases: &[String]) -> Option<(usize, usize)> {
    for alias in aliases {
        for (start, _) in clean.match_indices(alias) {
            let end = start + alias.len();
            if is_inside_quotes(clean, start, end) {
                continue;
            }
            if !alias_boundaries_match(clean, alias, start, end) {
                continue;
            }
            let before = &clean[..start];
            let after = &clean[end..];
            if THIRD_PERSON_VERBS
                .contains(&before.split_whitespace().next_back().unwrap_or_default())
            {
                continue;
            }
            let prefix_words = before.split_whitespace().count();
            let prefix_chars = before.chars().count();
            let suffix_words = after.split_whitespace().count();
            let suffix_chars = after.chars().count();
            if (prefix_words <= 6 && prefix_chars <= 48)
                || (suffix_words <= 3 && suffix_chars <= 24)
            {
                return Some((start, end));
            }
        }
    }
    None
}

fn mentions_any_alias_excluded(clean: &str, aliases: &[String]) -> bool {
    aliases.iter().any(|alias| clean.contains(alias.as_str()))
}

fn trim_punct_and_space(text: &str) -> &str {
    text.trim_matches(|c: char| {
        c.is_whitespace() || matches!(c, ',' | ':' | ';' | '-' | '!' | '?' | '.' | '…')
    })
}

fn strip_polite_particles(mut text: &str) -> &str {
    loop {
        text = trim_punct_and_space(text);
        let mut changed = false;
        for particle in POLITE_PARTICLES {
            if let Some(rest) = text.strip_prefix(particle) {
                text = rest;
                changed = true;
                break;
            }
            if let Some(rest) = text.strip_suffix(particle) {
                text = rest;
                changed = true;
                break;
            }
        }
        if !changed {
            break;
        }
    }
    trim_punct_and_space(text)
}

fn strip_greeting_prefix(mut text: &str) -> &str {
    loop {
        text = trim_punct_and_space(text);
        let mut changed = false;
        for greeting in GREETING_PREFIXES {
            if let Some(rest) = text.strip_prefix(greeting) {
                let is_ascii = greeting.is_ascii();
                if !is_ascii
                    || rest
                        .chars()
                        .next()
                        .is_none_or(|c| !c.is_ascii_alphanumeric())
                {
                    text = rest;
                    changed = true;
                    break;
                }
            }
        }
        if !changed {
            break;
        }
    }
    trim_punct_and_space(text)
}

fn has_request_content(clean: &str, alias_start: usize, alias_end: usize) -> bool {
    let before = strip_greeting_prefix(strip_polite_particles(&clean[..alias_start]));
    let after = strip_polite_particles(&clean[alias_end..]);
    !before.is_empty() || !after.is_empty()
}

fn is_barge_in_stop(clean: &str, aliases: &[String]) -> bool {
    let apostrophe_norm = clean.replace('\u{2019}', "'");
    if STOP_NEGATIONS
        .iter()
        .any(|neg| apostrophe_norm.contains(neg))
    {
        return false;
    }

    let mut stripped = trim_punct_and_space(&apostrophe_norm);
    for alias in aliases {
        if let Some(rest) = stripped.strip_prefix(alias.as_str()) {
            let next_ok = !alias.is_ascii()
                || rest
                    .chars()
                    .next()
                    .is_none_or(|c| !c.is_ascii_alphanumeric());
            if next_ok {
                stripped = trim_punct_and_space(rest);
                break;
            }
        }
        if let Some(rest) = stripped.strip_suffix(alias.as_str()) {
            let prev_ok = !alias.is_ascii()
                || rest
                    .chars()
                    .next_back()
                    .is_none_or(|c| !c.is_ascii_alphanumeric());
            if prev_ok {
                stripped = trim_punct_and_space(rest);
                break;
            }
        }
    }

    let stripped = strip_polite_particles(stripped);
    if THAI_STOP_PHRASES
        .iter()
        .any(|phrase| stripped == *phrase || stripped.starts_with(phrase))
    {
        return true;
    }
    ENGLISH_STOP_PHRASES.iter().any(|phrase| {
        if let Some(rest) = stripped.strip_prefix(phrase) {
            rest.is_empty()
                || rest
                    .chars()
                    .next()
                    .is_some_and(|c| !c.is_ascii_alphanumeric())
        } else {
            false
        }
    })
}
