use crate::preferences::validate_profile_label;
use crate::text::{has_disallowed_control, has_secret_pattern, utf16_len};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

const MAX_RATINGS: usize = 256;
const MAX_ID_BYTES: usize = 64;
const MAX_LABEL_UTF16: usize = 64;
const MAX_NOTE_UTF16: usize = 256;

#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComparisonChoice {
    A,
    B,
    Tie,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DimensionRating {
    pub a: u8,
    pub b: u8,
}

impl DimensionRating {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !(1..=5).contains(&self.a) || !(1..=5).contains(&self.b) {
            return Err("Rating scores must be between 1 and 5");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ComparisonRating {
    pub id: String,
    pub profile: String,
    pub label_a: String,
    pub label_b: String,
    pub pronunciation: DimensionRating,
    pub naturalness: DimensionRating,
    pub timing: DimensionRating,
    pub note: Option<String>,
    pub created_at_ms: u64,
}

impl ComparisonRating {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.id.trim().is_empty()
            || self.id.len() > MAX_ID_BYTES
            || self.id.contains('@')
            || has_disallowed_control(&self.id, false)
            || has_secret_pattern(&self.id, true)
            || has_voice_id_pattern(&self.id)
        {
            return Err("Invalid rating id");
        }
        validate_profile_label(&self.profile)?;
        validate_label(&self.label_a)?;
        validate_label(&self.label_b)?;
        self.pronunciation.validate()?;
        self.naturalness.validate()?;
        self.timing.validate()?;
        if let Some(note) = &self.note
            && (utf16_len(note) > MAX_NOTE_UTF16
                || note.contains('@')
                || has_disallowed_control(note, false)
                || has_secret_pattern(note, true)
                || has_voice_id_pattern(note))
        {
            return Err("Invalid rating note");
        }
        Ok(())
    }

    pub fn overall_winner(&self) -> ComparisonChoice {
        let total_a = u16::from(self.pronunciation.a)
            + u16::from(self.naturalness.a)
            + u16::from(self.timing.a);
        let total_b = u16::from(self.pronunciation.b)
            + u16::from(self.naturalness.b)
            + u16::from(self.timing.b);
        match total_a.cmp(&total_b) {
            Ordering::Greater => ComparisonChoice::A,
            Ordering::Less => ComparisonChoice::B,
            Ordering::Equal => ComparisonChoice::Tie,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct RatingStore {
    entries: Vec<ComparisonRating>,
}

impl RatingStore {
    pub fn record(&mut self, rating: ComparisonRating) -> Result<(), &'static str> {
        rating.validate()?;
        if let Some(pos) = self.entries.iter().position(|entry| entry.id == rating.id) {
            self.entries[pos] = rating;
            return Ok(());
        }
        if self.entries.len() >= MAX_RATINGS {
            return Err("Rating store limit reached");
        }
        self.entries.push(rating);
        Ok(())
    }

    pub fn list(&self) -> &[ComparisonRating] {
        &self.entries
    }

    pub fn delete(&mut self, id: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.id != id);
        self.entries.len() != before
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

fn validate_label(label: &str) -> Result<(), &'static str> {
    if label.trim().is_empty()
        || utf16_len(label) > MAX_LABEL_UTF16
        || label.contains('@')
        || has_disallowed_control(label, false)
        || has_secret_pattern(label, true)
        || has_voice_id_pattern(label)
    {
        return Err("Invalid comparison label");
    }
    Ok(())
}

fn has_voice_id_pattern(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.contains("voice_") || lower.contains("voicekey_")
}
