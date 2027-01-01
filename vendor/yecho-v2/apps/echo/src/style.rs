use crate::preferences::{DEFAULT_PARTICLE, MAX_PARTICLE_UTF16, validate_profile_label};
use crate::text::{has_disallowed_control, has_secret_pattern, utf16_len};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const MAX_PROFILES: usize = 64;
const MAX_SENTENCES_LIMIT: u8 = 12;

#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponseStyle {
    Concise,
    Casual,
    Professional,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplyLength {
    Brief,
    Short,
    Medium,
    Detailed,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponseLanguage {
    Thai,
    English,
    Mixed,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProfileStyle {
    pub style: ResponseStyle,
    pub particle: String,
    pub use_particle: bool,
    pub length: ReplyLength,
    pub max_sentences: Option<u8>,
    pub translate_opt_in: bool,
}

impl Default for ProfileStyle {
    fn default() -> Self {
        Self {
            style: ResponseStyle::Concise,
            particle: DEFAULT_PARTICLE.into(),
            use_particle: true,
            length: ReplyLength::Short,
            max_sentences: Some(2),
            translate_opt_in: false,
        }
    }
}

impl ProfileStyle {
    pub fn validate(&self) -> Result<(), &'static str> {
        if utf16_len(&self.particle) > MAX_PARTICLE_UTF16
            || has_disallowed_control(&self.particle, false)
            || has_secret_pattern(&self.particle, true)
        {
            return Err("Invalid polite particle");
        }
        if let Some(max) = self.max_sentences
            && !(1..=MAX_SENTENCES_LIMIT).contains(&max)
        {
            return Err("Invalid max_sentences value");
        }
        Ok(())
    }

    pub fn instructions(&self) -> String {
        let mut parts = Vec::with_capacity(4);
        let tone = match self.style {
            ResponseStyle::Concise => "Response style: concise, direct, no filler.",
            ResponseStyle::Casual => "Response style: casual, warm, conversational.",
            ResponseStyle::Professional => "Response style: professional, structured, calm.",
        };
        parts.push(tone.to_owned());

        let length_label = match self.length {
            ReplyLength::Brief => "brief",
            ReplyLength::Short => "short",
            ReplyLength::Medium => "medium",
            ReplyLength::Detailed => "detailed",
        };
        match self.max_sentences {
            Some(max) => parts.push(format!(
                "Reply length: {length_label}, at most {max} sentences."
            )),
            None => parts.push(format!("Reply length: {length_label}.")),
        }

        let particle = self.particle.trim();
        if self.use_particle
            && !particle.is_empty()
            && utf16_len(&self.particle) <= MAX_PARTICLE_UTF16
            && !has_disallowed_control(&self.particle, false)
            && !has_secret_pattern(&self.particle, true)
        {
            parts.push(format!(
                "In Thai, use polite particle \"{particle}\" naturally without repeating it excessively."
            ));
        }

        if self.translate_opt_in {
            parts.push(
                "Translation is enabled only when explicitly requested; preserve technical identifiers."
                    .into(),
            );
        } else {
            parts.push(
                "Follow conversational language intent; keep English acronyms inside Thai replies in Thai without translating unless opted in."
                    .into(),
            );
        }

        parts.join("\n")
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProfileStyles {
    styles: BTreeMap<String, ProfileStyle>,
}

impl ProfileStyles {
    pub fn set(&mut self, profile: &str, style: ProfileStyle) -> Result<(), &'static str> {
        validate_profile_label(profile)?;
        style.validate()?;
        if !self.styles.contains_key(profile) && self.styles.len() >= MAX_PROFILES {
            return Err("Profile style limit reached");
        }
        self.styles.insert(profile.to_owned(), style);
        Ok(())
    }

    pub fn get(&self, profile: &str) -> Option<&ProfileStyle> {
        self.styles.get(profile)
    }

    pub fn remove(&mut self, profile: &str) -> bool {
        self.styles.remove(profile).is_some()
    }
}

pub fn resolve_response_language(
    utterance: &str,
    requested_translation: Option<&str>,
    style: &ProfileStyle,
) -> ResponseLanguage {
    if style.translate_opt_in
        && let Some(target) = requested_translation
    {
        match target.trim().to_ascii_lowercase().as_str() {
            "th" | "thai" => return ResponseLanguage::Thai,
            "en" | "english" => return ResponseLanguage::English,
            "mixed" => return ResponseLanguage::Mixed,
            _ => {}
        }
    }

    let mut has_thai = false;
    let mut has_latin = false;
    for ch in utterance.chars() {
        if ('\u{0E01}'..='\u{0E3A}').contains(&ch) || ('\u{0E40}'..='\u{0E4E}').contains(&ch) {
            has_thai = true;
        } else if ch.is_ascii_alphabetic() {
            has_latin = true;
        }
    }

    if has_thai {
        ResponseLanguage::Thai
    } else if has_latin {
        ResponseLanguage::English
    } else {
        ResponseLanguage::Mixed
    }
}
