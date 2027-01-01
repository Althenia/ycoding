use crate::{Error, Result, now_ms};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const MISSING: Error = Error::new(
    "recap_permission",
    "There is no record that every speaker in this call allowed a recap. Read the saved transcript, or ask for permission in the next call.",
);
const DECLINED: Error = Error::new(
    "recap_declined",
    "Someone in this call spoke without allowing saving and a recap, or withdrew. Read the saved transcript, or ask everyone to allow both in the next call.",
);
const ENDED: Error = Error::new(
    "recap_expired",
    "The speakers' permission for a recap of this call has expired. Read the saved transcript.",
);
const ROUTE: Error = Error::new(
    "recap_route",
    "Speakers allowed a recap only with the provider account used in this call. Select a voice on that account. Replacing its key ends the permission.",
);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecapConsent {
    pub speaker: String,
    pub provider: String,
    pub account: String,
    pub expires_at_ms: Option<u64>,
}

impl RecapConsent {
    pub fn authorize(
        consents: &[Self],
        speakers: &[Option<String>],
        provider: &str,
        account: &str,
    ) -> Result<u64> {
        if consents.is_empty()
            || !speakers.iter().all(|speaker| {
                speaker
                    .as_ref()
                    .is_some_and(|id| consents.iter().any(|item| &item.speaker == id))
            })
        {
            return Err(MISSING);
        }
        let until = consents
            .iter()
            .map(|item| item.expires_at_ms)
            .collect::<Option<Vec<_>>>()
            .ok_or(DECLINED)?
            .into_iter()
            .min()
            .ok_or(MISSING)?;
        if until <= now_ms() {
            return Err(ENDED);
        }
        if consents
            .iter()
            .any(|item| item.provider != provider || item.account != account)
        {
            return Err(ROUTE);
        }
        Ok(until)
    }
}

#[derive(Default)]
pub(crate) struct Speakers {
    saved: BTreeMap<String, bool>,
    #[cfg(feature = "discord")]
    saving: Option<BTreeMap<String, std::time::Instant>>,
    #[cfg(feature = "discord")]
    pub captured: Option<std::time::Instant>,
    permitted: Option<BTreeMap<String, u64>>,
}

impl Speakers {
    #[cfg(feature = "discord")]
    pub fn saving(&mut self, speaker: &str, enabled: bool) {
        let saving = self.saving.get_or_insert_default();
        if enabled {
            saving
                .entry(speaker.into())
                .or_insert_with(std::time::Instant::now);
        } else {
            saving.remove(speaker);
        }
    }
    #[cfg(feature = "discord")]
    pub fn since(&self, speaker: &str) -> Option<std::time::Instant> {
        self.saving.as_ref()?.get(speaker).copied()
    }
    #[cfg(feature = "discord")]
    pub fn covers(&self, speaker: &str, captured: std::time::Instant) -> bool {
        self.saving.is_none() || self.since(speaker).is_some_and(|since| captured >= since)
    }

    pub fn spoke(&mut self, speaker: &str, saved: bool) {
        let complete = self.saved.entry(speaker.into()).or_insert(true);
        *complete &= saved;
    }
    pub fn settle(&mut self, permitted: Option<BTreeMap<String, u64>>) {
        self.permitted = permitted;
    }
    pub fn consents(&self, provider: &str, account: &str) -> Vec<RecapConsent> {
        let Some(permitted) = &self.permitted else {
            return Vec::new();
        };
        self.saved
            .iter()
            .map(|(speaker, complete)| RecapConsent {
                speaker: speaker.clone(),
                provider: provider.into(),
                account: account.into(),
                expires_at_ms: permitted.get(speaker).copied().filter(|_| *complete),
            })
            .collect()
    }
}

#[cfg(feature = "discord")]
#[test]
fn saving_never_reaches_back_before_grant_or_across_withdrawal() {
    let mut call = Speakers::default();
    call.saving("one", true);
    let start = call.since("one").unwrap();
    let before = start - std::time::Duration::from_secs(1);
    assert!(!call.covers("one", before));
    assert!(!call.covers("two", start));
    call.saving("one", true);
    assert!(call.covers("one", start));
    call.saving("one", false);
    assert!(!call.covers("one", start));
    call.saving("one", true);
    assert!(!call.covers("one", start));
    assert!(call.covers("one", call.since("one").unwrap()));
}

#[test]
fn only_settled_choices_of_people_who_spoke_become_recap_evidence() {
    let permitted = || BTreeMap::from([("a".into(), 9), ("b".into(), 8), ("silent".into(), 7)]);
    let mut call = Speakers::default();
    call.spoke("a", true);
    call.spoke("b", false);
    call.spoke("b", true);
    call.spoke("c", true);
    assert!(call.consents("google", "work").is_empty());
    call.settle(Some(permitted()));
    let evidence = call.consents("google", "work");
    assert_eq!(
        evidence
            .iter()
            .map(|item| (item.speaker.as_str(), item.expires_at_ms))
            .collect::<Vec<_>>(),
        [("a", Some(9)), ("b", None), ("c", None)]
    );
    assert!(
        evidence
            .iter()
            .all(|item| item.provider == "google" && item.account == "work")
    );
    call.settle(None);
    assert!(call.consents("google", "work").is_empty());
}
