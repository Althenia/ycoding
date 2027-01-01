use crate::preferences::validate_profile_label;
use crate::text::{has_disallowed_control, has_secret_pattern, utf16_len};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const MAX_RULES_PER_PROFILE: usize = 128;
const MAX_PROFILES: usize = 64;
const MAX_TERM_UTF16: usize = 64;
const MAX_SPOKEN_UTF16: usize = 128;

#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TermKind {
    Name,
    Abbreviation,
    TechnicalIdentifier,
    Number,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LanguageHint {
    Thai,
    English,
    Mixed,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PronunciationRule {
    pub term: String,
    pub spoken: String,
    pub kind: TermKind,
    pub language_hint: LanguageHint,
    pub case_sensitive: bool,
}

impl PronunciationRule {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.term.trim().is_empty()
            || utf16_len(&self.term) > MAX_TERM_UTF16
            || has_disallowed_control(&self.term, false)
            || has_secret_pattern(&self.term, true)
        {
            return Err("Invalid pronunciation term");
        }
        if self.spoken.trim().is_empty()
            || utf16_len(&self.spoken) > MAX_SPOKEN_UTF16
            || has_disallowed_control(&self.spoken, false)
            || has_secret_pattern(&self.spoken, true)
        {
            return Err("Invalid pronunciation spoken text");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PronunciationPreview {
    pub original: String,
    pub rendered: String,
    pub applied_rules: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RulePreview {
    pub original: String,
    pub with_rule: String,
    pub without_rule: String,
    pub changed: bool,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PronunciationMode {
    TextRewrite,
    Unsupported,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DictionarySupport {
    pub supported: bool,
    pub mode: PronunciationMode,
    pub reason: Option<String>,
}

pub fn dictionary_support(provider: &str, model: &str, pipeline: &str) -> DictionarySupport {
    if pipeline == "hybrid"
        && matches!(
            (provider, model),
            (
                "google",
                "gemini-3.8-flash-tts" | "gemini-3.8-flash-lite-tts"
            )
        )
    {
        return DictionarySupport {
            supported: true,
            mode: PronunciationMode::TextRewrite,
            reason: None,
        };
    }
    let reason = if pipeline == "native" || model.contains("live") || model.contains("realtime") {
        "Native audio routes bypass text-rewrite pronunciation dictionaries"
    } else {
        "Route does not expose a verified text-rewrite synthesis stage"
    };
    DictionarySupport {
        supported: false,
        mode: PronunciationMode::Unsupported,
        reason: Some(reason.into()),
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct PronunciationDictionary {
    rules: Vec<PronunciationRule>,
}

impl PronunciationDictionary {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn upsert(&mut self, rule: PronunciationRule) -> Result<(), &'static str> {
        rule.validate()?;
        if let Some(pos) = self.rules.iter().position(|existing| {
            if rule.case_sensitive && existing.case_sensitive {
                existing.term == rule.term
            } else {
                existing.term.eq_ignore_ascii_case(&rule.term)
            }
        }) {
            self.rules[pos] = rule;
            return Ok(());
        }
        if self.rules.len() >= MAX_RULES_PER_PROFILE {
            return Err("Pronunciation dictionary limit reached");
        }
        self.rules.push(rule);
        Ok(())
    }

    pub fn remove(&mut self, term: &str) -> bool {
        let before = self.rules.len();
        self.rules
            .retain(|existing| !existing.term.eq_ignore_ascii_case(term));
        self.rules.len() != before
    }

    pub fn reset(&mut self) {
        self.rules.clear();
    }

    pub fn rules(&self) -> &[PronunciationRule] {
        &self.rules
    }

    pub fn preview_text(&self, text: &str, reviewed: bool) -> PronunciationPreview {
        if reviewed || self.rules.is_empty() || text.is_empty() {
            return PronunciationPreview {
                original: text.to_owned(),
                rendered: text.to_owned(),
                applied_rules: Vec::new(),
            };
        }

        let mut sorted: Vec<&PronunciationRule> = self.rules.iter().collect();
        sorted.sort_by_key(|rule| std::cmp::Reverse(rule.term.len()));

        let protected = find_protected_ranges(text);
        let mut rendered = String::with_capacity(text.len());
        let mut applied_rules = Vec::new();
        let mut cursor = 0usize;

        for (start, end) in protected {
            if cursor < start {
                rewrite_unprotected(
                    &text[cursor..start],
                    &sorted,
                    &mut rendered,
                    &mut applied_rules,
                );
            }
            rendered.push_str(&text[start..end]);
            cursor = end;
        }
        if cursor < text.len() {
            rewrite_unprotected(&text[cursor..], &sorted, &mut rendered, &mut applied_rules);
        }

        PronunciationPreview {
            original: text.to_owned(),
            rendered,
            applied_rules,
        }
    }

    pub fn preview_rule(&self, text: &str, term: &str) -> RulePreview {
        let with_rule = self.preview_text(text, false).rendered;
        let mut without = self.clone();
        without.remove(term);
        let without_rule = without.preview_text(text, false).rendered;
        let changed = with_rule != without_rule;
        RulePreview {
            original: text.to_owned(),
            with_rule,
            without_rule,
            changed,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProfileDictionaries {
    profiles: BTreeMap<String, PronunciationDictionary>,
}

impl ProfileDictionaries {
    pub fn upsert_rule(
        &mut self,
        profile: &str,
        rule: PronunciationRule,
    ) -> Result<(), &'static str> {
        validate_profile_label(profile)?;
        if !self.profiles.contains_key(profile) && self.profiles.len() >= MAX_PROFILES {
            return Err("Profile dictionary limit reached");
        }
        self.profiles
            .entry(profile.to_owned())
            .or_default()
            .upsert(rule)
    }

    pub fn get(&self, profile: &str) -> Option<&PronunciationDictionary> {
        self.profiles.get(profile)
    }

    pub fn reset_profile(&mut self, profile: &str) -> bool {
        self.profiles.remove(profile).is_some()
    }
}

fn find_protected_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i..].starts_with(b"```") {
            let start = i;
            let end = text[i + 3..]
                .find("```")
                .map_or(bytes.len(), |offset| i + 3 + offset + 3);
            ranges.push((start, end));
            i = end;
            continue;
        }
        if bytes[i] == b'`'
            && let Some(offset) = text[i + 1..].find('`')
        {
            let end = i + 1 + offset + 1;
            ranges.push((i, end));
            i = end;
            continue;
        }
        if bytes[i..].starts_with(b"https://") || bytes[i..].starts_with(b"http://") {
            let start = i;
            let end = text[start..]
                .char_indices()
                .find(|&(_, c)| {
                    c.is_whitespace() || matches!(c, ')' | ']' | '>' | '"' | '\'' | '`')
                })
                .map_or(bytes.len(), |(offset, _)| start + offset);
            ranges.push((start, end));
            i = end;
            continue;
        }
        let step = text[i..].chars().next().map_or(1, char::len_utf8);
        i += step;
    }

    ranges
}

fn rewrite_unprotected(
    slice: &str,
    rules: &[&PronunciationRule],
    out: &mut String,
    applied: &mut Vec<String>,
) {
    let mut pos = 0usize;
    while pos < slice.len() {
        let mut matched: Option<(&PronunciationRule, usize)> = None;
        for &rule in rules {
            if let Some(end) = match_rule_at(slice, pos, rule) {
                matched = Some((rule, end));
                break;
            }
        }
        if let Some((rule, end)) = matched {
            out.push_str(&rule.spoken);
            if !applied.iter().any(|existing| existing == &rule.term) {
                applied.push(rule.term.clone());
            }
            pos = end;
            continue;
        }
        let Some(ch) = slice[pos..].chars().next() else {
            break;
        };
        out.push(ch);
        pos += ch.len_utf8();
    }
}

fn match_rule_at(slice: &str, pos: usize, rule: &PronunciationRule) -> Option<usize> {
    let tail = &slice[pos..];
    let match_len = if rule.case_sensitive {
        tail.starts_with(&rule.term).then_some(rule.term.len())?
    } else {
        match_case_insensitive_len(tail, &rule.term)?
    };
    let end = pos + match_len;

    if rule
        .term
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
        && slice[..pos]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }
    if rule
        .term
        .chars()
        .next_back()
        .is_some_and(|c| c.is_ascii_alphanumeric())
        && slice[end..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }

    Some(end)
}

fn match_case_insensitive_len(text: &str, term: &str) -> Option<usize> {
    let mut text_chars = text.char_indices();
    let mut term_chars = term.chars();
    let mut consumed = 0usize;

    loop {
        let Some(expected) = term_chars.next() else {
            return Some(consumed);
        };
        let (idx, actual) = text_chars.next()?;
        if !actual.to_lowercase().eq(expected.to_lowercase()) {
            return None;
        }
        consumed = idx + actual.len_utf8();
    }
}
