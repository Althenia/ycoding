use super::engine::{ChoiceOption, ScoreLevel, TypedQuestion};
use ycoding_schema::JsonValue;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Classify,
    Predict,
    Select,
    Rank,
    Score,
    Verify,
    Compare,
    Diagnose,
    Recommend,
    Critic,
}

impl Operation {
    pub const ALL: [Self; 10] = [
        Self::Classify,
        Self::Predict,
        Self::Select,
        Self::Rank,
        Self::Score,
        Self::Verify,
        Self::Compare,
        Self::Diagnose,
        Self::Recommend,
        Self::Critic,
    ];

    pub fn rule(self) -> &'static str {
        match self {
            Self::Classify => "Name what the evidence is, not what would be convenient.",
            Self::Predict => "Judge what will happen from the evidence, not from hope.",
            Self::Select => "Select every option the evidence supports and no other.",
            Self::Rank => "Order by need for the stated purpose; equal need keeps the given order.",
            Self::Score => "Score only what the evidence shows, by the listed levels.",
            Self::Verify => "Confirm the claim only if the evidence proves it.",
            Self::Compare => "Grade every option by the same criteria.",
            Self::Diagnose => "Name the cause the evidence shows, not the most common one.",
            Self::Recommend => "Recommend one listed step; it is advice and grants nothing.",
            Self::Critic => "Name a fault only if the evidence shows it.",
        }
    }

    pub fn question(
        self,
        name: impl Into<String>,
        instructions: impl Into<String>,
        choices: Vec<ChoiceOption>,
    ) -> TypedQuestion {
        let (name, instructions) = (name.into(), instructions.into());
        match self {
            Self::Predict | Self::Verify => TypedQuestion::Boolean { name, instructions },
            Self::Classify | Self::Diagnose | Self::Recommend | Self::Critic => {
                TypedQuestion::Choice {
                    name,
                    instructions,
                    choices,
                }
            }
            Self::Compare => TypedQuestion::GradedChoice {
                name,
                instructions,
                choices,
            },
            Self::Select => TypedQuestion::MultiSelect {
                name,
                instructions,
                choices,
                min_items: None,
                max_items: None,
            },
            Self::Rank => TypedQuestion::Ranking {
                name,
                instructions,
                choices,
                top_k: None,
            },
            Self::Score => TypedQuestion::ScoreOrdinal {
                name,
                instructions,
                levels: choices
                    .into_iter()
                    .map(|choice| ScoreLevel {
                        label: match choice.value {
                            JsonValue::String(value) => value.to_utf8().unwrap_or_default(),
                            value => ycoding_schema::stringify_json(&value),
                        },
                        description: choice.description,
                    })
                    .collect(),
            },
        }
    }
}
