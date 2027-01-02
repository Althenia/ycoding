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
        ui::{ModelChoice, ModelIdentity, ModelItem, SpeedTier},
        view,
    };

    #[derive(Debug, PartialEq, Eq)]
    pub struct Key(ModelIdentity, Option<ModelChoice>);

    pub struct Row<'a> {
        pub item: &'a ModelItem,
        // A Recent row specifies a profile even when that choice is the provider default.
        pub recent: Option<&'a ModelChoice>,
        pub heading: Option<&'a str>,
    }

    impl Row<'_> {
        pub fn key(&self) -> Key {
            Key(self.item.identity.clone(), self.recent.cloned())
        }
    }

    pub fn activation<'a, 'b>(rows: &'a [Row<'b>], cursor: Option<&Key>) -> Option<&'a Row<'b>> {
        match cursor {
            Some(key) => rows.iter().find(|row| row.key() == *key),
            None => rows.first(),
        }
    }

    pub fn family(item: &ModelItem) -> &str {
        item.speed
            .as_ref()
            .map_or(&item.identity.id, |speed| &speed.base)
    }

    pub fn display_name(items: &[ModelItem], item: &ModelItem) -> String {
        if item.identity.provider_id == "grok"
            && ycoding_schema::model::grok_name_is_stale(&item.name, &item.identity.id)
        {
            return ycoding_schema::model::grok_display_name(&item.identity.id);
        }
        let Some(speed) = &item.speed else {
            return item.name.clone();
        };
        if let Some(base) = items.iter().find(|base| {
            base.identity.provider_id == item.identity.provider_id
                && base.identity.id == speed.base
                && base.speed.is_none()
        }) {
            return base.name.clone();
        }
        let name = item.name.trim_end();
        let tail = match speed.tier {
            SpeedTier::Fast => "fast",
            SpeedTier::Ultrafast => "ultrafast",
        };
        if name.len() > tail.len()
            && name
                .get(name.len() - tail.len()..)
                .is_some_and(|end| end.eq_ignore_ascii_case(tail))
        {
            let prefix = &name[..name.len() - tail.len()];
            if prefix.ends_with([' ', '-', '–', '—', ':']) {
                let base = prefix.trim_end_matches([' ', '-', '–', '—', ':']);
                if !base.is_empty() {
                    return base.to_owned();
                }
            }
        }
        name.to_owned()
    }

    fn tier(item: &ModelItem) -> usize {
        match item.speed.as_ref().map(|speed| speed.tier) {
            None => 0,
            Some(SpeedTier::Fast) => 1,
            Some(SpeedTier::Ultrafast) => 2,
        }
    }

    pub fn speeds(
        items: &[ModelItem],
        selected: &ModelItem,
        profile: Option<&str>,
        variant: Option<&str>,
    ) -> impl Iterator<Item = (&'static str, bool, ModelChoice)> + use<> {
        let routes = ["Standard", "Fast", "Ultrafast"].map(|label| (label, None));
        let routes = items.iter().fold(routes, |mut routes, candidate| {
            if candidate.identity.provider_id == selected.identity.provider_id
                && family(candidate) == family(selected)
                && let Some(variants) = view::variants(candidate, profile)
            {
                let route = &mut routes[tier(candidate)].1;
                if route.is_none() || candidate.identity == selected.identity {
                    *route = Some((
                        candidate.identity == selected.identity,
                        ModelChoice {
                            identity: candidate.identity.clone(),
                            profile: profile.map(str::to_owned),
                            variant: variant
                                .filter(|name| variants.iter().any(|value| value == name))
                                .map(str::to_owned),
                        },
                    ));
                }
            }
            routes
        });
        let show = selected.speed.is_some() || routes[1].1.is_some() || routes[2].1.is_some();
        routes.into_iter().filter_map(move |(label, route)| {
            let (active, choice) = route.filter(|_| show)?;
            Some((label, active, choice))
        })
    }

    pub fn rows<'a>(
        items: &'a [ModelItem],
        recent: &'a [(u64, ModelChoice)],
        query: &str,
    ) -> Vec<Row<'a>> {
        let query = query.trim().to_lowercase();
        let matches = |item: &ModelItem| {
            let name = display_name(items, item);
            [
                name.as_str(),
                family(item),
                item.identity.id.as_str(),
                item.identity.provider_id.as_str(),
            ]
            .into_iter()
            .chain(item.profiles.iter().map(|profile| profile.name.as_str()))
            .any(|value| value.to_lowercase().contains(&query))
        };
        let key = |item: &'a ModelItem| (item.identity.provider_id.as_str(), family(item));
        let rank = |item: &ModelItem| (!item.enabled && item.profiles.is_empty(), tier(item));
        let mut families = std::collections::HashMap::new();
        for item in items {
            let base = families.entry(key(item)).or_insert(item);
            if rank(item) < rank(base) {
                *base = item;
            }
        }
        let mut shown = std::collections::HashSet::new();
        let mut recent_profiles = std::collections::HashSet::new();
        let mut rows = Vec::new();
        for (_, choice) in recent.iter().filter(|_| query.is_empty()) {
            if let Some(item) = items.iter().find(|item| item.identity == choice.identity)
                && recent_profiles.insert((key(item), choice.profile.as_deref()))
            {
                shown.insert(key(item));
                let heading = rows.is_empty().then_some("Recent");
                rows.push(Row {
                    item,
                    recent: Some(choice),
                    heading,
                });
            }
        }
        let mut all = families
            .into_iter()
            .filter_map(|(key, item)| (!shown.contains(&key) && matches(item)).then_some(item))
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
        items: &[ModelItem],
        item: &ModelItem,
        prior: Option<(&ModelIdentity, Option<&str>, Option<&str>)>,
        recent: Option<&ModelChoice>,
    ) -> ModelChoice {
        let item = prior
            .filter(|_| recent.is_none())
            .and_then(|(identity, _, _)| {
                items.iter().find(|candidate| {
                    candidate.identity == *identity
                        && candidate.identity.provider_id == item.identity.provider_id
                        && family(candidate) == family(item)
                })
            })
            .unwrap_or(item);
        if item.variant_only() {
            let preferred = recent
                .and_then(|choice| choice.variant.as_deref())
                .or_else(|| prior.filter(|(id, _, _)| **id == item.identity)?.2);
            let variant = preferred
                .into_iter()
                .chain(["medium", "high", "low"])
                .find_map(|level| item.variants.iter().find(|value| *value == level))
                .or_else(|| item.variants.first());
            return ModelChoice {
                identity: item.identity.clone(),
                profile: None,
                variant: variant.cloned(),
            };
        }
        if let Some(recent) = recent {
            return recent.clone();
        }
        let (profile, variant) = if let Some((model, profile, variant)) = prior
            && model == &item.identity
        {
            (profile, variant)
        } else if let Some((model, Some(profile), _)) = prior
            && model.provider_id == item.identity.provider_id
        {
            (Some(profile), None)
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
        match choice.profile.as_deref() {
            Some(name) => !item
                .profiles
                .iter()
                .any(|profile| profile.name == name && profile.active),
            None => !item.enabled && !item.variant_only(),
        }
    }

    pub fn context(item: &ModelItem, profile: Option<&str>) -> String {
        // Location catalogs publish the provider default's model limits.
        let verified = match profile {
            Some(name) => item
                .profiles
                .iter()
                .any(|profile| profile.name == name && profile.active),
            None => item.enabled || item.variant_only(),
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
pub(crate) use rows::{
    Key, activation, choose, context, display_name, family, needs_profile, rows, speeds,
};

#[cfg(test)]
mod tests {
    use super::{record_usage, rows::*};
    use crate::ui::{ModelChoice, ModelIdentity, ModelItem, ModelProfile, ModelSpeed, SpeedTier};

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
            speed: None,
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
    fn speed_families_project_recents_and_orphans_without_losing_targets() {
        let mut base = item("p", "standard");
        base.profiles[1].variants = vec!["max".into()];
        let mut fast = item("p", "priority");
        fast.name = "Shared Fast".into();
        fast.speed = Some(ModelSpeed {
            base: "standard".into(),
            tier: SpeedTier::Fast,
        });
        let mut orphan = item("p", "orphan-route");
        orphan.name = "Other Ultrafast".into();
        orphan.speed = Some(ModelSpeed {
            base: "absent".into(),
            tier: SpeedTier::Ultrafast,
        });
        let mut unrelated = item("p", "unrelated-fast");
        unrelated.name = "Unrelated Fast".into();
        let items = [base, fast, orphan, unrelated];
        let recent_choice = choice(&items[1], Some("Home"));
        let recent = [
            (3, recent_choice.clone()),
            (2, choice(&items[0], Some("Home"))),
        ];
        let listed = rows(&items, &recent, "");
        assert_eq!(listed.len(), 3);
        assert_eq!(display_name(&items, listed[0].item), "Shared");
        assert_eq!(
            choose(&items, listed[0].item, None, listed[0].recent),
            recent_choice
        );
        assert_eq!(display_name(&items, &items[2]), "Other");
        assert_eq!(display_name(&items, &items[3]), "Unrelated Fast");
        assert_eq!(rows(&items, &[], "shared").len(), 1);
        assert_eq!(
            choose(
                &items,
                &items[0],
                Some((&items[1].identity, Some("Home"), Some("high"))),
                None
            ),
            recent_choice
        );
        let speeds = speeds(&items, &items[1], Some("Home"), Some("high")).collect::<Vec<_>>();
        assert_eq!(speeds.len(), 2);
        assert_eq!((speeds[0].0, speeds[0].1), ("Standard", false));
        assert_eq!((speeds[1].0, speeds[1].1), ("Fast", true));
        assert_eq!(speeds[1].2, recent_choice);
        assert_eq!(speeds[0].2.identity, items[0].identity);
        assert_eq!(speeds[0].2.profile.as_deref(), Some("Home"));
        assert_eq!(speeds[0].2.variant, None);
    }

    #[test]
    fn model_search_finds_profile_and_route_without_crossing_providers() {
        let mut first = item("one", "custom");
        first.profiles[0].name = "Research".into();
        let items = [first, item("two", "custom")];
        let matches = rows(&items, &[], "research");
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].item.identity, items[0].identity);
        assert!(matches[0].recent.is_none());
        let recent = [(1, choice(&items[0], None))];
        assert_ne!(
            rows(&items, &recent, "")[0].key(),
            rows(&items, &[], "")[0].key()
        );
    }

    #[test]
    fn model_enter_after_removal_never_activates_a_replacement() {
        let items = [item("a", "same"), item("b", "same")];
        let original = rows(&items, &[], "");
        let cursor = original[1].key();
        let refreshed = rows(&items[..1], &[], "");
        assert!(activation(&refreshed, Some(&cursor)).is_none());
        assert_eq!(
            activation(&refreshed, None).unwrap().item.identity,
            items[0].identity
        );
        assert_eq!(
            activation(&original, Some(&cursor)).unwrap().item.identity,
            items[1].identity
        );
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
            [Some("Work"), None, Some("Home")],
        );
        let prior = Some((&model.identity, Some("Home"), Some("high")));
        assert_eq!(
            choose(&items, model, prior, listed[0].recent),
            choice(model, Some("Work"))
        );
        assert!(!needs_profile(model, &choice(model, Some("Home"))));
        let named = rows(&items, &restored, " HOME ");
        assert_eq!(named.len(), 2);
        assert!(named.iter().all(|row| row.recent.is_none()));
        assert!(rows(&items, &restored, "homework").is_empty());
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
    fn antigravity_variant_only_rows_offer_efforts_without_a_profile_or_base() {
        let mut model = item("antigravity", "gemini-4-neon");
        model.enabled = false;
        model.profiles.clear();
        model.variants = vec!["low".into(), "medium".into(), "high".into()];
        let items = std::slice::from_ref(&model);
        let listed = rows(items, &[], "neon");
        assert_eq!(listed.len(), 1);
        let selected = choose(items, listed[0].item, None, None);
        assert!(!needs_profile(&model, &selected));
        assert_eq!(selected.variant.as_deref(), Some("medium"));
        assert_eq!(crate::view::variants(&model, None).unwrap(), model.variants);
        assert_eq!(context(&model, None), "128,512 tokens");
        let recent = choice(&model, None);
        assert_eq!(choose(items, &model, None, Some(&recent)), recent);
        let catalog = crate::ui::ModelCatalog {
            configured: Vec::new(),
            source: crate::ui::ModelSource::Directory(None),
            items: vec![model],
            current: None,
            default: None,
            running: false,
            agents: Vec::new(),
            location_default: None,
        };
        assert!(crate::view::listed_choice(&catalog, &selected));
        for variant in [None, Some("max".into())] {
            let invalid = ModelChoice {
                variant,
                ..selected.clone()
            };
            assert!(!crate::view::listed_choice(&catalog, &invalid));
        }
    }

    #[test]
    fn profile_choice_is_explicit_and_does_not_inherit_other_capabilities() {
        let mut model = item("p", "m");
        assert_eq!(
            crate::management::provider_display_name("anthropic", None),
            "Anthropic"
        );
        let chosen = choose(&[], &model, None, None);
        assert!(!needs_profile(&model, &chosen));
        assert_eq!(
            crate::view::variants(&model, Some("Home")).unwrap(),
            ["high"]
        );
        model.enabled = false;
        model.profiles.retain(|profile| profile.active);
        let only = choose(&[], &model, None, None);
        assert_eq!(only.profile.as_deref(), Some("Home"));
        assert!(!needs_profile(&model, &only));
        let prior = Some((&model.identity, Some("missing"), Some("high")));
        let stale = choose(&[], &model, prior, None);
        assert_eq!(stale.profile.as_deref(), Some("missing"));
        assert!(needs_profile(&model, &stale));
    }

    #[test]
    fn keeps_exact_model_profile_and_honors_explicit_recent_default() {
        let first = item("a", "one");
        let second = item("a", "two");
        let other = item("b", "two");
        let prior = Some((&first.identity, Some("Work"), Some("high")));
        let carried = choose(&[], &second, prior, None);
        assert_eq!(carried.profile.as_deref(), Some("Work"));
        assert!(needs_profile(&second, &carried));
        assert_eq!(choose(&[], &other, prior, None).profile, None);
        let default = choice(&second, None);
        let selected = choose(&[], &second, prior, Some(&default));
        assert_eq!(selected, default);
    }
}
