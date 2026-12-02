use crate::ui::ModelChoice;

const RECENT_LIMIT: usize = 20;

pub(crate) fn record_usage(
    recent: &mut Vec<(u64, ModelChoice)>,
    usage: impl IntoIterator<Item = (u64, ModelChoice)>,
) {
    recent.extend(usage);
    recent.sort_by_key(|(time, _)| std::cmp::Reverse(*time));
    let mut seen = std::collections::HashSet::new();
    recent.retain(|(_, choice)| {
        seen.insert((
            choice.identity.provider_id.clone(),
            choice.identity.id.clone(),
            choice.profile.clone(),
        ))
    });
    recent.truncate(RECENT_LIMIT);
}

#[cfg(any(test, target_os = "macos"))]
mod rows {
    use crate::{
        ui::{ModelChoice, ModelIdentity, ModelItem},
        view,
    };

    #[derive(Debug, PartialEq, Eq)]
    pub struct Key(ModelIdentity);

    impl From<&ModelIdentity> for Key {
        fn from(identity: &ModelIdentity) -> Self {
            Self(identity.clone())
        }
    }

    pub struct Row<'a> {
        pub item: &'a ModelItem,
        // A Recent row specifies a profile even when that choice is the provider default.
        pub recent: Option<&'a ModelChoice>,
        pub heading: Option<&'a str>,
    }

    impl Row<'_> {
        pub fn key(&self) -> Key {
            Key::from(&self.item.identity)
        }
    }

    pub fn rows<'a>(
        items: &'a [ModelItem],
        recent: &'a [(u64, ModelChoice)],
        query: &str,
    ) -> Vec<Row<'a>> {
        let query = query.trim().to_lowercase();
        let matches = |item: &ModelItem| {
            [
                item.name.as_str(),
                item.identity.id.as_str(),
                item.identity.provider_id.as_str(),
            ]
            .into_iter()
            .any(|value| value.to_lowercase().contains(&query))
        };
        let mut shown = std::collections::HashSet::new();
        let mut rows = Vec::new();
        for (_, choice) in recent.iter().filter(|_| query.is_empty()) {
            if let Some(item) = items.iter().find(|item| item.identity == choice.identity)
                && shown.insert((&item.identity.provider_id, &item.identity.id))
            {
                let heading = rows.is_empty().then_some("Recent");
                rows.push(Row {
                    item,
                    recent: Some(choice),
                    heading,
                });
            }
        }
        let mut all = items
            .iter()
            .filter(|item| {
                matches(item) && shown.insert((&item.identity.provider_id, &item.identity.id))
            })
            .collect::<Vec<_>>();
        all.sort_by(|left, right| {
            (&left.identity.provider_id, &left.name, &left.identity.id).cmp(&(
                &right.identity.provider_id,
                &right.name,
                &right.identity.id,
            ))
        });
        let mut provider = None;
        for item in all {
            let name = item.identity.provider_id.as_str();
            let heading = (provider != Some(name)).then_some(name);
            provider = Some(name);
            rows.push(Row {
                item,
                recent: None,
                heading,
            });
        }
        rows
    }

    pub fn choose(
        item: &ModelItem,
        prior: Option<(&ModelIdentity, Option<&str>, Option<&str>)>,
        recent: Option<&ModelChoice>,
    ) -> ModelChoice {
        let (profile, variant) = if let Some((model, profile, variant)) = prior
            && model == &item.identity
        {
            (profile, variant)
        } else if let Some((model, Some(profile), _)) = prior
            && model.provider_id == item.identity.provider_id
            && recent.is_none_or(|choice| choice.profile.is_none())
        {
            (Some(profile), None)
        } else if let Some(recent) = recent {
            (recent.profile.as_deref(), recent.variant.as_deref())
        } else if !item.enabled && item.profiles.len() == 1 && item.profiles[0].active {
            (Some(item.profiles[0].name.as_str()), None)
        } else {
            (None, None)
        };
        let variant = variant.filter(|name| {
            view::variants(item, profile)
                .is_some_and(|variants| variants.iter().any(|variant| variant == name))
        });
        ModelChoice {
            identity: item.identity.clone(),
            profile: profile.map(str::to_owned),
            variant: variant.map(str::to_owned),
        }
    }

    pub fn needs_profile(item: &ModelItem, choice: &ModelChoice) -> bool {
        usize::from(item.enabled) + item.profiles.len() > 1
            || match choice.profile.as_deref() {
                Some(name) => !item
                    .profiles
                    .iter()
                    .any(|profile| profile.name == name && profile.active),
                None => !item.enabled,
            }
    }

    pub fn context(item: &ModelItem, profile: Option<&str>) -> String {
        // Location catalogs publish the provider default's model limits.
        let verified = match profile {
            Some(name) => item
                .profiles
                .iter()
                .any(|profile| profile.name == name && profile.active),
            None => item.enabled,
        };
        if !verified || item.context_limit == 0 {
            return "Context unavailable".into();
        }
        // Display exact catalog limits without rounding or guessing account-specific values.
        let digits = item.context_limit.to_string();
        let mut display = String::new();
        for (index, digit) in digits.bytes().enumerate() {
            if index > 0 && (digits.len() - index).is_multiple_of(3) {
                display.push(',');
            }
            display.push(char::from(digit));
        }
        format!("{display} tokens")
    }
}

#[cfg(target_os = "macos")]
pub(crate) use rows::{Key, choose, context, needs_profile, rows};

#[cfg(test)]
mod tests {
    use super::{record_usage, rows::*};
    use crate::ui::{ModelChoice, ModelIdentity, ModelItem, ModelProfile};

    fn item(provider_id: &str, id: &str) -> ModelItem {
        ModelItem {
            identity: ModelIdentity {
                provider_id: provider_id.into(),
                id: id.into(),
            },
            name: "Shared".into(),
            enabled: true,
            context_limit: 128_512,
            variants: vec!["low".into()],
            profiles: ["Work", "Home"]
                .map(|name| ModelProfile {
                    name: name.into(),
                    active: name == "Home",
                    variants: vec!["high".into()],
                })
                .into(),
        }
    }

    fn choice(item: &ModelItem, profile: Option<&str>) -> ModelChoice {
        ModelChoice {
            identity: item.identity.clone(),
            profile: profile.map(str::to_owned),
            variant: Some("high".into()),
        }
    }

    #[test]
    fn restarted_model_picker_projects_saved_order_and_exact_profiles() {
        use crate::preferences::{
            Selection, load_recent_models, recent_models_path, save_recent_models,
        };
        use ring::rand::{SecureRandom, SystemRandom};
        use std::{fs, path::PathBuf};

        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let mut nonce = [0u8; 16];
        SystemRandom::new().fill(&mut nonce).unwrap();
        let directory = std::env::temp_dir().join(format!(
            "ycoding-model-picker-restart-{:032x}",
            u128::from_ne_bytes(nonce)
        ));
        fs::create_dir(&directory).unwrap();
        let fixture = Fixture(directory);
        let preferences = fixture.0.join("backend-preferences.json");
        let path = recent_models_path(&preferences, &Selection::Own);
        let items = [item("z", "model"), item("a", "other")];
        let model = &items[0];
        save_recent_models(
            &path,
            &[
                (1, choice(model, Some("Home"))),
                (2, choice(model, None)),
                (3, choice(model, Some("Work"))),
            ],
        )
        .unwrap();

        let restored = load_recent_models(&path).unwrap();
        let listed = rows(&items, &restored, "");
        assert_eq!(
            listed
                .iter()
                .filter_map(|row| row.heading)
                .collect::<Vec<_>>(),
            ["Recent", "a"],
        );
        assert_eq!(
            listed
                .iter()
                .filter_map(|row| row.recent)
                .map(|choice| choice.profile.as_deref())
                .collect::<Vec<_>>(),
            [Some("Work")],
        );
        let prior = Some((&model.identity, Some("Home"), Some("high")));
        assert_eq!(
            choose(model, prior, listed[0].recent),
            choice(model, Some("Home"))
        );
        assert!(needs_profile(model, &choice(model, Some("Home"))));
        assert!(rows(&items, &restored, " HOME ").is_empty());
        assert_eq!(rows(&items, &restored, "model").len(), 1);
        assert_eq!(context(listed[0].item, None), "128,512 tokens");
    }

    #[test]
    fn orders_actual_usage_before_provider_groups_and_keeps_profiles_distinct() {
        let items = [item("z", "first"), item("a", "second"), item("z", "third")];
        let mut recent = Vec::new();
        record_usage(
            &mut recent,
            [
                (1, choice(&items[0], Some("Work"))),
                (5, choice(&items[0], None)),
                (2, choice(&items[0], Some("Home"))),
                (3, choice(&items[0], Some("Work"))),
            ],
        );
        assert_eq!(
            recent.iter().map(|(time, _)| *time).collect::<Vec<_>>(),
            [5, 3, 2]
        );
        let result = rows(&items, &recent, "");
        assert_ne!(result[1].key(), result[2].key());
        assert_eq!(
            result
                .iter()
                .filter_map(|row| row.heading)
                .collect::<Vec<_>>(),
            ["Recent", "a", "z"]
        );
        assert_eq!(result[0].recent.unwrap().profile.as_deref(), None);
        assert_eq!(rows(&items, &recent, "third")[0].item.identity.id, "third");
        assert_eq!(
            rows(&items, &recent, "home")
                .iter()
                .filter(|row| row.recent.is_some())
                .count(),
            0
        );
        assert_eq!(context(&items[0], None), "128,512 tokens");
        assert_eq!(context(&items[0], Some("Home")), "128,512 tokens");
        assert_eq!(context(&items[0], Some("Work")), "Context unavailable");
        assert_eq!(context(&items[0], Some("Missing")), "Context unavailable");
    }

    #[test]
    fn profile_choice_is_explicit_and_does_not_inherit_other_capabilities() {
        let mut model = item("p", "m");
        assert_eq!(
            crate::management::provider_display_name("anthropic", None),
            "Anthropic"
        );
        let chosen = choose(&model, None, None);
        assert!(needs_profile(&model, &chosen));
        assert_eq!(
            crate::view::variants(&model, Some("Home")).unwrap(),
            ["high"]
        );
        model.enabled = false;
        model.profiles.retain(|profile| profile.active);
        let only = choose(&model, None, None);
        assert_eq!(only.profile.as_deref(), Some("Home"));
        assert!(!needs_profile(&model, &only));
        let prior = Some((&model.identity, Some("missing"), Some("high")));
        let stale = choose(&model, prior, None);
        assert_eq!(stale.profile.as_deref(), Some("missing"));
        assert!(needs_profile(&model, &stale));
    }

    #[test]
    fn keeps_exact_model_profile_and_honors_explicit_recent_default() {
        let first = item("a", "one");
        let second = item("a", "two");
        let other = item("b", "two");
        let prior = Some((&first.identity, Some("Work"), Some("high")));
        let carried = choose(&second, prior, None);
        assert_eq!(carried.profile.as_deref(), Some("Work"));
        assert!(needs_profile(&second, &carried));
        assert_eq!(choose(&other, prior, None).profile, None);
        let default = choice(&second, None);
        let selected = choose(&second, prior, Some(&default));
        assert_eq!(selected.profile.as_deref(), Some("Work"));
        assert_eq!(selected.variant, None);
        assert!(needs_profile(&second, &selected));
    }
}
