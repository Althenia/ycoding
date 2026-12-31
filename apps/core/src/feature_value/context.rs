use super::{DAY, count, row};
use std::collections::BTreeMap;
use ycoding_schema::{
    feature_value::{MAX_TREND, Point, Row},
    provider_request::{AttemptContext, ContextItem},
};

#[derive(Default)]
struct Items {
    fresh: u64,
    replayed: u64,
    retained: u64,
    tokens: u64,
}

impl Items {
    fn add(&mut self, item: Option<&ContextItem>) {
        if let Some(item) = item {
            self.fresh = self.fresh.saturating_add(item.fresh.get() as u64);
            self.replayed = self.replayed.saturating_add(item.replayed.get() as u64);
            self.retained = self.retained.saturating_add(item.retained.get() as u64);
            self.tokens = self.tokens.saturating_add(item.tokens.get() as u64);
        }
    }

    fn detail(&self, label: &str) -> String {
        format!(
            "{label} {}/{}/{} ({} tokens)",
            self.fresh, self.replayed, self.retained, self.tokens
        )
    }
}

#[derive(Default)]
struct Axis {
    exposed: u64,
    unknown: u64,
    days: BTreeMap<i64, u64>,
}

impl Axis {
    fn record(&mut self, day: i64, present: Option<bool>) {
        match present {
            Some(true) => {
                self.exposed += 1;
                *self.days.entry(day).or_default() += 1;
                if self.days.len() > MAX_TREND {
                    self.days.pop_first();
                }
            }
            Some(false) => {}
            None => self.unknown += 1,
        }
    }
}

#[derive(Default)]
pub(super) struct Context {
    physical: u64,
    omitted: u64,
    groups: [u64; 4],
    recall: Axis,
    harness: Axis,
    memory: Items,
    skills: Items,
    notice: Items,
    delegated: Items,
    lessons: Items,
    other: Items,
    withheld: u64,
    dropped: u64,
}

impl Context {
    pub(super) fn add(&mut self, at: i64, attempts: u64, exposures: &[AttemptContext]) {
        let day = at / DAY * DAY;
        self.physical = self.physical.saturating_add(attempts);
        self.omitted = self
            .omitted
            .saturating_add(attempts.saturating_sub(exposures.len() as u64));
        for exposure in exposures {
            self.recall.record(day, exposure.recall);
            self.harness.record(day, exposure.harness);
            if let Some((recall, harness)) = exposure.recall.zip(exposure.harness) {
                self.groups[usize::from(recall) + 2 * usize::from(harness)] += 1;
            }
            self.memory.add(exposure.memory.as_ref());
            self.skills.add(exposure.skills.as_ref());
            self.notice.add(exposure.notice.as_ref());
            self.delegated.add(exposure.delegated.as_ref());
            self.lessons.add(exposure.lessons.as_ref());
            self.other.add(exposure.other.as_ref());
            self.withheld = self.withheld.saturating_add(exposure.withheld.get() as u64);
            self.dropped = self.dropped.saturating_add(exposure.dropped.get() as u64);
        }
    }

    pub(super) fn unknown(&self) -> u64 {
        self.physical.saturating_sub(self.groups.iter().sum())
    }

    pub(super) fn rows(self, legacy: u64) -> Option<[Row; 2]> {
        let [neither, recall, harness, both] = self.groups;
        let groups = format!(
            "v2 physical attempts: neither {neither}, Recall only {recall}, Harness² only {harness}, both {both}, unknown {} ({} missing receipts). Excludes {legacy} legacy requests. Trends count exposures, not independent trials.",
            self.unknown(),
            self.omitted,
        );
        let evidence = |axis: Axis, id: &str, details: String, tokens: u64| {
            let mut value = row(
                id,
                "observational",
                "physical_attempt",
                format!("{groups} {details}"),
            )?;
            let missing = axis.unknown.saturating_add(self.omitted);
            value.observations = count(self.physical);
            value.physical = value.observations;
            value.exposed = count(axis.exposed);
            value.overlap = count(both);
            value.unknown = count(missing);
            value.reason = Some("exposure_not_assignment".into());
            if self.physical == 0 {
                value.status = if legacy > 0 {
                    "legacy"
                } else {
                    "no_observations"
                }
                .into();
            } else if missing == self.physical {
                value.status = "unknown".into();
            } else if missing > 0 || legacy > 0 {
                value.status = "partial".into();
            }
            if axis.exposed > 0 {
                value.context_tokens = count(tokens);
                value.trend = Some(
                    axis.days
                        .into_iter()
                        .map(|(day, exposures)| {
                            Some(Point {
                                from: count(day as u64)?,
                                observations: count(exposures)?,
                                failed: None,
                                physical: None,
                                known_cost: None,
                            })
                        })
                        .collect::<Option<Vec<_>>>()?,
                );
            }
            Some(value)
        };
        let recall_tokens = self
            .memory
            .tokens
            .saturating_add(self.skills.tokens)
            .saturating_add(self.notice.tokens)
            .saturating_add(self.delegated.tokens);
        let recall_details = format!(
            "Fresh/replayed/retained: {}; {}; {}; {}. Separate: {}. Estimated added tokens exclude retained text.",
            self.memory.detail("memory"),
            self.skills.detail("skills"),
            self.notice.detail("notices"),
            self.delegated.detail("delegation"),
            self.other.detail("other"),
        );
        let lesson_details = format!(
            "Fresh/replayed/retained: {}. {} withheld lesson slots; {} dropped context items across all sources. Estimated added tokens exclude retained text.",
            self.lessons.detail("lessons"),
            self.withheld,
            self.dropped,
        );
        Some([
            evidence(self.recall, "service.recall", recall_details, recall_tokens)?,
            evidence(
                self.harness,
                "service.harness",
                lesson_details,
                self.lessons.tokens,
            )?,
        ])
    }
}
