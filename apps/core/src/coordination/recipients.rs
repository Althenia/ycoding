use std::collections::BTreeSet;

pub const CATEGORIES: [&str; 4] = ["question", "permission", "completion", "failure"];
pub const MAX_EXCLUDED: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recipients {
    pub master_only: bool,
    pub categories: BTreeSet<String>,
    pub machine: bool,
    pub master: bool,
    pub excluded: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Audience {
    pub muted: bool,
    pub excluded: Vec<String>,
}

impl Default for Recipients {
    fn default() -> Self {
        Self {
            master_only: false,
            categories: CATEGORIES.iter().map(|value| (*value).to_owned()).collect(),
            machine: true,
            master: true,
            excluded: BTreeSet::new(),
        }
    }
}

pub fn valid_subscription_id(value: &str) -> bool {
    value.len() == 22
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

impl Recipients {
    pub fn encode(&self) -> String {
        serde_json::json!({
            "scope": if self.master_only { "master" } else { "all" },
            "categories": self.categories,
            "machine": self.machine,
            "master": self.master,
            "excludedSubscriptionIDs": self.excluded,
        })
        .to_string()
    }

    pub fn decode(value: &str) -> Self {
        Self::parse(value).unwrap_or_default()
    }

    pub fn parse(value: &str) -> Option<Self> {
        let value: serde_json::Value = serde_json::from_str(value).ok()?;
        let strings = |field: &str| -> Option<BTreeSet<String>> {
            value
                .get(field)?
                .as_array()?
                .iter()
                .map(|item| item.as_str().map(str::to_owned))
                .collect()
        };
        Self::new(
            value.get("scope")?.as_str()?,
            strings("categories")?,
            value.get("machine")?.as_bool()?,
            value.get("master")?.as_bool()?,
            strings("excludedSubscriptionIDs")?,
        )
    }

    pub fn new(
        scope: &str,
        categories: BTreeSet<String>,
        machine: bool,
        master: bool,
        excluded: BTreeSet<String>,
    ) -> Option<Self> {
        let master_only = match scope {
            "all" => false,
            "master" => true,
            _ => return None,
        };
        (categories
            .iter()
            .all(|value| CATEGORIES.contains(&value.as_str()))
            && excluded.len() <= MAX_EXCLUDED
            && excluded.iter().all(|value| valid_subscription_id(value)))
        .then_some(Self {
            master_only,
            categories,
            machine,
            master,
            excluded,
        })
    }

    pub fn audience(&self, from_master: bool, category: &str) -> Audience {
        Audience {
            muted: (self.master_only && !from_master) || !self.categories.contains(category),
            excluded: self.excluded.iter().cloned().collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "AAAAAAAAAAAAAAAAAAAAAA";

    #[test]
    fn a_missing_or_damaged_record_is_the_default_of_everyone() {
        for damaged in [
            "",
            "{}",
            "[1]",
            r#"{"scope":"nobody","categories":[],"machine":true,"master":true,"excludedSubscriptionIDs":[]}"#,
        ] {
            assert_eq!(Recipients::decode(damaged), Recipients::default());
        }
        assert_eq!(
            Recipients::default().audience(false, "completion"),
            Audience {
                muted: false,
                excluded: Vec::new()
            }
        );
    }

    #[test]
    fn a_saved_record_round_trips_and_leaves_one_recipient_off() {
        let saved = Recipients {
            machine: false,
            excluded: [ID.to_owned()].into(),
            ..Recipients::default()
        };
        assert_eq!(Recipients::decode(&saved.encode()), saved);
        assert_eq!(
            saved.audience(true, "question").excluded,
            vec![ID.to_owned()]
        );
    }

    #[test]
    fn scope_and_category_mute_only_what_they_name() {
        let saved = Recipients {
            master_only: true,
            categories: ["question".to_owned()].into(),
            ..Recipients::default()
        };
        assert!(saved.audience(false, "question").muted);
        assert!(saved.audience(true, "completion").muted);
        assert!(!saved.audience(true, "question").muted);
    }

    #[test]
    fn a_push_endpoint_is_never_accepted_as_a_subscription_id() {
        assert!(!valid_subscription_id("https://push.example/abc"));
    }
}
