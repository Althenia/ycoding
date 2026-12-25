use serde_json::{Value, json};
use std::collections::BTreeMap;
use ycoding_core::{
    resources::memory::Scope,
    session::recall::{Appended, Context},
    tools::policy::{Effect, permissions},
};
use ycoding_schema::{LosslessString, recall, session_id::SessionId};

#[derive(Debug)]
pub enum Delivery {
    Denied,
    Skipped,
    Budget,
    Searched(Vec<String>),
}

impl Delivery {
    pub fn hit(&self, relevant: &BTreeMap<String, u32>) -> Option<bool> {
        let Self::Searched(ids) = self else {
            return None;
        };
        Some(match relevant.is_empty() {
            true => !ids.is_empty(),
            false => ids.iter().any(|id| relevant.contains_key(id)),
        })
    }
}

pub fn rate(hits: usize, total: usize) -> Value {
    match total {
        0 => json!("no rate"),
        _ => json!(hits as f64 / total as f64),
    }
}

pub fn percentile(sorted: &[u128], pct: usize) -> u128 {
    sorted[(sorted.len() * pct).div_ceil(100).max(1) - 1]
}

pub fn permitted(
    context: &Context,
    session: &SessionId,
    agent: &LosslessString,
) -> Result<bool, permissions::Error> {
    let root = context
        .memory
        .status(Scope::Repository)
        .expect("memory state")
        .root;
    let resource = LosslessString::from(root.to_string_lossy().as_ref());
    ["memory", "memory_read"]
        .into_iter()
        .try_fold(true, |allowed, action| {
            let effect = context.permissions.evaluate_effective(
                session,
                Some(agent),
                &action.into(),
                &resource,
            )?;
            Ok(allowed && effect == Effect::Allow)
        })
}

pub fn delivery(appended: Appended) -> Delivery {
    match appended.abstention {
        Some(recall::Abstention::Denied) => return Delivery::Denied,
        Some(recall::Abstention::OutOfBudget) => return Delivery::Budget,
        _ => {}
    }
    if !appended.injected && appended.items.is_empty() && appended.abstention.is_none() {
        return Delivery::Skipped;
    }
    Delivery::Searched(
        appended
            .items
            .into_iter()
            .filter(|item| item.stage == recall::Stage::Injected)
            .map(|item| item.id.to_utf8().unwrap())
            .collect(),
    )
}

#[derive(Default)]
pub struct Opportunities {
    pub eligible: usize,
    pub denied: usize,
    pub skipped: usize,
    pub budget: usize,
}

impl Opportunities {
    pub fn count(&mut self, delivery: Delivery) -> Option<Vec<String>> {
        match delivery {
            Delivery::Denied => self.denied += 1,
            Delivery::Skipped => self.skipped += 1,
            Delivery::Budget => self.budget += 1,
            Delivery::Searched(ids) => {
                self.eligible += 1;
                return Some(ids);
            }
        }
        None
    }
}

#[derive(Default)]
pub struct Score {
    opportunities: Opportunities,
    positives: usize,
    found: usize,
    negatives: usize,
    false_hits: usize,
}

impl Score {
    pub fn add(&mut self, relevant: &BTreeMap<String, u32>, delivery: Delivery) {
        let hit = delivery.hit(relevant);
        self.opportunities.count(delivery);
        let Some(hit) = hit else {
            return;
        };
        if relevant.is_empty() {
            self.negatives += 1;
            self.false_hits += usize::from(hit);
            return;
        }
        self.positives += 1;
        self.found += usize::from(hit);
    }

    pub fn json(&self) -> Value {
        json!({
            "eligible": self.opportunities.eligible,
            "denied": self.opportunities.denied,
            "skipped": self.opportunities.skipped,
            "budget": self.opportunities.budget,
            "positives": self.positives,
            "recall_at_5": rate(self.found, self.positives),
            "negatives": self.negatives,
            "false_hits": self.false_hits,
        })
    }
}
