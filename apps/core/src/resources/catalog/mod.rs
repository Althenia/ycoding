use super::{auth, config::Configuration, credential, model as routing};
use crate::tools::policy::{Policy, PolicyEffect, Statement};
use std::collections::BTreeSet;
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonObject, JsonValue, LosslessString, model, provider,
};

mod accounts;
mod builtin;
pub(crate) mod date;
mod discovery;
pub use accounts::{AccountCatalog, eligible as codex_eligible};
pub mod models_dev;
mod variants;
pub use discovery::{Composition, DiscoveryDiagnostic};

#[derive(Clone, Debug, PartialEq)]
pub struct ProviderRecord {
    pub provider: provider::Info,
    pub models: Vec<model::Info>,
    pub environment: Vec<LosslessString>,
}
#[derive(Clone)]
struct Account {
    credential: LosslessString,
    generation: i64,
    provider: provider::Id,
    models: Vec<model::Info>,
}
#[derive(Clone, Default)]
pub struct Catalog {
    pub event_source: crate::event_feed::EventSource,
    pub providers: Vec<ProviderRecord>,
    default: Option<model::Ref>,
    upstream: BTreeSet<provider::Id>,
    configured_models: BTreeSet<(provider::Id, model::Id)>,
    compatible_endpoints: BTreeSet<provider::Id>,
    accounts: Vec<Account>,
    contextual: BTreeSet<provider::Id>,
    connected: BTreeSet<LosslessString>,
    denied: BTreeSet<provider::Id>,
    unsupported_temperature: BTreeSet<(provider::Id, LosslessString)>,
    disabled_builtins: BTreeSet<String>,
    generated: Vec<Generated>,
    policy: Policy,
    context_window_tokens: i64,
    antigravity_route: crate::tools::builtin::antigravity::Route,
    anthropic_route: auth::claude::Route,
}
#[derive(Clone)]
struct Generated {
    account: Option<(LosslessString, i64)>,
    provider: provider::Id,
    model: LosslessString,
    variant: model::Variant,
}

impl Catalog {
    pub fn integrations(&self) -> Vec<provider::IntegrationRef> {
        let builtins = routing::BUILTIN_PROVIDER_IDS
            .iter()
            .map(|id| provider::Id((*id).into()))
            .filter(|id| {
                self.provider_permitted(id)
                    && (id.0.as_str() != Some("google") || self.provider_runnable(id))
            });
        let custom = self
            .compatible_endpoints
            .iter()
            .filter(|id| id.0.as_str() != Some("openai") && self.provider_runnable(id))
            .cloned();
        builtins
            .chain(custom)
            .map(|provider_id| provider::IntegrationRef {
                integration_id: self
                    .provider(&provider_id)
                    .and_then(|provider| provider.integration_id.clone())
                    .filter(|integration| {
                        provider_id
                            .0
                            .as_str()
                            .is_none_or(|id| !routing::BUILTIN_PROVIDER_IDS.contains(&id))
                            || integration.as_lossless() == &provider_id.0
                    })
                    .unwrap_or_else(|| {
                        ycoding_schema::integration::Id::new(provider_id.0.clone())
                            .expect("integration ID")
                    }),
                provider_id,
            })
            .collect()
    }
    pub fn available_providers(&self, saved: &[credential::Info]) -> Vec<&provider::Info> {
        self.providers
            .iter()
            .map(|record| &record.provider)
            .filter(|provider| self.provider_available(provider, saved))
            .collect()
    }
    pub fn configured_default(&self) -> Option<&model::Ref> {
        self.default.as_ref()
    }
    pub fn set_default(&mut self, selection: Option<model::Ref>) {
        self.default = selection;
        if self
            .event_source
            .emit(crate::event_feed::Data::CatalogUpdated(Box::new(
                ycoding_schema::catalog::Empty,
            )))
            .is_err()
        {
            eprintln!("Catalog event publication failed");
        }
    }
    pub fn new(snapshots: Vec<models_dev::Snapshot>) -> Self {
        Self::with_context_window(
            snapshots,
            super::config::DEFAULT_MODEL_CONTEXT_WINDOW_TOKENS,
        )
    }
    fn with_context_window(
        snapshots: Vec<models_dev::Snapshot>,
        context_window_tokens: i64,
    ) -> Self {
        let snapshots = snapshots
            .into_iter()
            .filter(|snapshot| !snapshot.info.id.is_retired_route())
            .collect::<Vec<_>>();
        let unsupported_temperature = snapshots
            .iter()
            .flat_map(|snapshot| {
                snapshot
                    .unsupported_temperature
                    .iter()
                    .cloned()
                    .map(|id| (snapshot.info.id.clone(), id))
            })
            .collect();
        let mut catalog = Self {
            unsupported_temperature,
            upstream: snapshots
                .iter()
                .map(|snapshot| snapshot.info.id.clone())
                .collect(),
            event_source: Default::default(),
            providers: snapshots
                .into_iter()
                .map(|snapshot| {
                    let mut info = snapshot.info;
                    if info.id.0.as_str() == Some("anthropic") {
                        info.name = "Anthropic".into();
                    }
                    info.integration_id = Some(
                        ycoding_schema::integration::Id::new(info.id.0.clone())
                            .expect("integration IDs accept strings"),
                    );
                    let mut models = snapshot.models;
                    cap_context_window(&mut models, context_window_tokens);
                    if info.package == "aisdk:@ai-sdk/openai".into() {
                        for model in &mut models {
                            if model.id == "gpt-5-chat-latest".into() {
                                model.enabled = false;
                            }
                        }
                    }
                    if info.package == "aisdk:@openrouter/ai-sdk-provider".into() {
                        info.package = "@ycoding-ai/ai/providers/openrouter".into();
                        let defaults = object(&[
                            (
                                "HTTP-Referer",
                                "https://github.com/Althenia/ycoding".encode(),
                            ),
                            ("X-OpenRouter-Title", "YCoding".encode()),
                            ("X-OpenRouter-Categories", "cli-agent".encode()),
                        ]);
                        let JsonValue::Object(mut headers) = defaults else {
                            unreachable!()
                        };
                        if let Some(existing) = &info.overlays.headers {
                            for (key, value) in existing.iter() {
                                headers.insert(key.clone(), value.clone());
                            }
                        }
                        headers.insert("X-Title".into(), "YCoding".encode());
                        info.overlays.headers = Some(headers);
                        for model in &mut models {
                            model.package = Some(info.package.clone());
                            if model.id == "gpt-5-chat-latest".into()
                                || model.id == "openai/gpt-5-chat".into()
                            {
                                model.enabled = false;
                            }
                        }
                    }
                    ProviderRecord {
                        provider: info,
                        models,
                        environment: snapshot.environment,
                    }
                })
                .collect(),
            ..Self::default()
        };
        catalog.context_window_tokens = context_window_tokens;
        let mut antigravity = builtin::antigravity().expect("fixed Antigravity catalog");
        cap_context_window(&mut antigravity.models, context_window_tokens);
        catalog.providers.push(antigravity);
        catalog
    }
    pub fn supports_temperature(&self, provider: &provider::Id, id: &LosslessString) -> bool {
        !self
            .unsupported_temperature
            .contains(&(provider.clone(), id.clone()))
    }
    pub fn from_config(
        snapshots: Vec<models_dev::Snapshot>,
        config: &Configuration,
    ) -> Result<Self, models_dev::Error> {
        let mut catalog =
            Self::with_context_window(snapshots, config.model_context_window_tokens());
        let documents = config
            .entries
            .iter()
            .filter_map(|entry| match entry {
                super::config::Entry::Document { info, .. } => Some(info.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        catalog.configure(&documents)?;
        Ok(catalog)
    }
    pub fn antigravity_route(&self) -> crate::tools::builtin::antigravity::Route {
        self.antigravity_route
    }
    pub fn uses_antigravity_cli(&self, selection: &model::Ref) -> bool {
        crate::tools::builtin::antigravity::selected_for(selection, self.antigravity_route)
    }
    pub fn uses_antigravity_acp(&self, selection: &model::Ref) -> bool {
        self.antigravity_route == crate::tools::builtin::antigravity::Route::Acp
            && crate::tools::builtin::antigravity::selected_for(selection, self.antigravity_route)
    }
    fn custom_accounting_model(&self, model: &model::Info) -> bool {
        self.compatible_endpoints.contains(&model.provider_id)
            && self
                .configured_models
                .contains(&(model.provider_id.clone(), model.id.clone()))
    }
    pub(crate) fn accounting_costs(
        &self,
        provider_id: &provider::Id,
        id: &model::Id,
        model: Option<&model::Info>,
        profile: Option<&model::ProfileName>,
        saved: &[credential::Info],
    ) -> (Vec<model::Cost>, Vec<model::Cost>) {
        let mut rates = model.map(|info| info.cost.clone()).unwrap_or_default();
        if rates.is_empty()
            && let Some(alias) = model
            && alias.model_id != alias.id
            && let Some(master) = self.get(provider_id, &alias.model_id, profile, saved)
        {
            rates = master.cost;
        }
        let router_id = if provider_id.0.as_str() == Some("openrouter") {
            id.clone()
        } else {
            LosslessString::from_utf16(
                provider_id
                    .0
                    .code_units()
                    .chain(std::iter::once('/' as u16))
                    .chain(id.code_units())
                    .collect(),
            )
        };
        let router = self
            .get(&provider::Id("openrouter".into()), &router_id, None, saved)
            .map(|model| model.cost)
            .unwrap_or_default();
        if rates.iter().all(|rate| rate.tier.is_some())
            && model.is_some_and(|info| self.custom_accounting_model(info))
        {
            let first = rates
                .iter()
                .filter_map(|rate| rate.tier.as_ref().map(|tier| tier.size.get()))
                .min();
            rates.extend(router.into_iter().filter(|rate| {
                rate.tier
                    .as_ref()
                    .is_none_or(|tier| first.is_none_or(|size| tier.size.get() < size))
            }));
            if rates.iter().all(|rate| rate.tier.is_some()) {
                let zero = ycoding_schema::money::UsdPerMillionTokens::zero();
                rates.push(model::Cost {
                    tier: None,
                    input: zero,
                    output: zero,
                    cache: model::CacheCost {
                        read: zero,
                        write: zero,
                    },
                });
            }
            return (rates, Vec::new());
        }
        (rates, router)
    }
    pub fn antigravity_cost(&self, id: &model::Id) -> Vec<model::Cost> {
        let priced = |provider: &str| {
            self.providers
                .iter()
                .find(|record| record.provider.id.0.as_str() == Some(provider))
                .and_then(|record| record.models.iter().find(|model| &model.id == id))
                .map(|model| model.cost.clone())
                .filter(|cost| !cost.is_empty())
        };
        priced(crate::tools::builtin::antigravity::PROVIDER_ID)
            .or_else(|| {
                let name = id.as_str()?;
                let first_party = [
                    ("gemini-", "google"),
                    ("claude-", "anthropic"),
                    ("gpt-", "openai"),
                ]
                .into_iter()
                .find_map(|(prefix, provider)| name.starts_with(prefix).then_some(provider))?;
                priced(first_party)
            })
            .unwrap_or_default()
    }
    pub fn anthropic_route(&self) -> auth::claude::Route {
        self.anthropic_route
    }
    pub fn set_anthropic_route(&mut self, route: auth::claude::Route) {
        self.anthropic_route = route;
        self.updated();
    }
    pub fn uses_anthropic_acp(&self) -> bool {
        self.anthropic_route == auth::claude::Route::Acp
    }
    pub fn effective_context_window(
        &self,
        provider: &provider::Id,
        model: &model::Id,
        reported: i64,
    ) -> i64 {
        let configured = self
            .providers
            .iter()
            .find(|record| &record.provider.id == provider)
            .and_then(|record| {
                record
                    .models
                    .iter()
                    .find(|candidate| &candidate.id == model)
            })
            .filter(|candidate| candidate.limit.context.get() > 0)
            .map_or_else(
                || self.effective_context_window_tokens(),
                |candidate| candidate.limit.context.get(),
            );
        reported.min(configured)
    }
    pub fn cap_model_context_window(&self, model: &mut model::Info) {
        let effective =
            self.effective_context_window(&model.provider_id, &model.id, model.limit.context.get());
        model.limit.context = ycoding_schema::schema::Int::new(effective)
            .expect("effective model context windows are positive");
        if effective > 0
            && let Some(input) = model.limit.input
            && input.get() > effective
        {
            model.limit.input = Some(
                ycoding_schema::schema::Int::new(effective)
                    .expect("effective model context windows are positive"),
            );
        }
    }
    pub(crate) fn cap_models_context_window(&self, models: &mut [model::Info]) {
        cap_context_window(models, self.effective_context_window_tokens());
    }
    pub fn set_antigravity_route(&mut self, route: crate::tools::builtin::antigravity::Route) {
        self.antigravity_route = route;
        self.updated();
    }
    fn hides_antigravity_oauth(&self, id: &provider::Id) -> bool {
        self.antigravity_route.uses_cli()
            && id.0.as_str() == Some(crate::tools::builtin::antigravity::PROVIDER_ID)
    }
    pub fn provider(&self, id: &provider::Id) -> Option<&provider::Info> {
        if id.is_retired() || self.hides_antigravity_oauth(id) {
            return None;
        }
        self.providers
            .iter()
            .find(|p| &p.provider.id == id)
            .map(|p| &p.provider)
    }
    pub fn set_connected(&mut self, integration: LosslessString, connected: bool) {
        if connected {
            self.connected.insert(integration);
            self.updated();
            return;
        }
        self.connected.remove(&integration);
        self.updated();
    }
    pub fn set_denied(&mut self, provider: provider::Id, denied: bool) {
        if denied {
            self.denied.insert(provider);
            self.updated();
            return;
        }
        self.denied.remove(&provider);
        self.updated();
    }
    pub fn set_disabled(&mut self, id: &provider::Id, disabled: bool) {
        if let Some(record) = self.providers.iter_mut().find(|p| &p.provider.id == id) {
            record.provider.disabled = Some(disabled);
            self.updated();
        }
    }
    pub fn account_update(
        &mut self,
        credential: &credential::Info,
        provider: provider::Id,
        mut models: Vec<model::Info>,
    ) {
        if provider.is_retired_route() {
            return;
        }
        cap_context_window(&mut models, self.effective_context_window_tokens());
        self.contextual.insert(provider.clone());
        self.accounts.retain(|account| {
            account.credential != *credential.id()
                || (account.generation == credential.account_generation()
                    && account.provider != provider)
        });
        let accounts = &self.accounts;
        self.generated.retain(|item| {
            item.account
                .as_ref()
                .is_none_or(|(credential, generation)| {
                    accounts.iter().any(|account| {
                        &account.credential == credential
                            && account.generation == *generation
                            && account.provider == item.provider
                    })
                })
        });
        self.accounts.push(Account {
            credential: credential.id().clone(),
            generation: credential.account_generation(),
            provider,
            models,
        });
        self.updated();
    }
    pub fn account_clear(&mut self, provider: &provider::Id) {
        self.contextual.insert(provider.clone());
        self.accounts
            .retain(|account| &account.provider != provider);
        self.generated
            .retain(|item| item.account.is_none() || &item.provider != provider);
        self.updated();
    }
    fn account(
        &self,
        credential: &credential::Info,
        provider: &provider::Id,
    ) -> Option<&[model::Info]> {
        self.accounts
            .iter()
            .find(|account| {
                account.credential == *credential.id()
                    && account.generation == credential.account_generation()
                    && &account.provider == provider
            })
            .map(|a| a.models.as_slice())
    }
    pub fn provider_runnable(&self, id: &provider::Id) -> bool {
        if self.hides_antigravity_oauth(id) {
            return false;
        }
        let package_allowed = |package| self.package_runnable(id, package);
        self.provider_permitted(id)
            && self
                .providers
                .iter()
                .find(|record| &record.provider.id == id)
                .is_some_and(|record| {
                    record
                        .provider
                        .integration_id
                        .as_ref()
                        .is_none_or(|integration| {
                            integration.as_lossless() == &id.0
                                || self.compatible_endpoints.contains(id)
                                    && id.0.as_str() != Some("openai")
                                    && integration.as_lossless().as_str().is_some_and(|name| {
                                        !routing::BUILTIN_PROVIDER_IDS.contains(&name)
                                    })
                        })
                        && (package_allowed(&record.provider.package)
                            || record
                                .models
                                .iter()
                                .any(|model| model.package.as_ref().is_some_and(package_allowed)))
                })
    }
    pub(crate) fn model_runnable(&self, model: &model::Info) -> bool {
        self.provider_runnable(&model.provider_id)
            && model
                .package
                .as_ref()
                .is_some_and(|package| self.package_runnable(&model.provider_id, package))
    }
    fn package_runnable(&self, id: &provider::Id, package: &provider::Package) -> bool {
        use routing::ProviderFamily::{
            Anthropic, Antigravity, Compatible, Google, OpenAI, OpenRouter,
        };
        if id.0.as_str() == Some("anthropic")
            && package.as_str() == Some(auth::claude::sdk::PACKAGE)
        {
            return true;
        }
        match (id.0.as_str(), routing::family(package)) {
            (Some("openai"), Ok(OpenAI))
            | (Some("anthropic"), Ok(Anthropic))
            | (Some("openrouter"), Ok(OpenRouter))
            | (Some("google"), Ok(Google))
            | (Some("antigravity"), Ok(Antigravity)) => true,
            (_, Ok(Compatible)) => self.compatible_endpoints.contains(id),
            _ => false,
        }
    }
    pub fn provider_available(
        &self,
        provider: &provider::Info,
        saved: &[credential::Info],
    ) -> bool {
        if !self.provider_runnable(&provider.id) {
            return false;
        }
        if self.compatible_endpoints.contains(&provider.id) {
            return true;
        }
        if provider
            .overlays
            .settings
            .as_ref()
            .and_then(|s| get(&s.0, "apiKey"))
            .is_some_and(|v| matches!(v, JsonValue::String(_)))
        {
            return true;
        }
        let integration = provider
            .integration_id
            .as_ref()
            .map(|id| id.as_lossless())
            .unwrap_or(&provider.id.0);
        if saved.iter().any(|c| c.integration_id() == integration)
            || self.connected.contains(integration)
        {
            return true;
        }
        provider.integration_id.is_none()
    }
    pub fn provider_permitted(&self, id: &provider::Id) -> bool {
        !id.is_retired() && self.provider_policy_allows(id)
    }

    pub(crate) fn provider_policy_allows(&self, id: &provider::Id) -> bool {
        !self
            .providers
            .iter()
            .find(|p| &p.provider.id == id)
            .is_some_and(|p| p.provider.disabled == Some(true))
            && !self.denied.contains(id)
            && self
                .policy
                .evaluate(&"provider.use".into(), &id.0, PolicyEffect::Allow)
                == PolicyEffect::Allow
    }
    pub fn get(
        &self,
        provider: &provider::Id,
        id: &model::Id,
        profile: Option<&model::ProfileName>,
        saved: &[credential::Info],
    ) -> Option<model::Info> {
        if provider.is_retired() || self.hides_antigravity_oauth(provider) {
            return None;
        }
        let record = self.providers.iter().find(|p| &p.provider.id == provider)?;
        let model = record.models.iter().find(|m| &m.id == id).or_else(|| {
            saved
                .iter()
                .find_map(|c| self.account(c, provider)?.iter().find(|m| &m.id == id))
        });
        if let Some(profile) = profile {
            let integration = record
                .provider
                .integration_id
                .as_ref()
                .map(|i| i.as_lossless())
                .unwrap_or(&provider.0);
            let matching = saved
                .iter()
                .filter(|c| c.integration_id() == integration && c.label() == &profile.0)
                .collect::<Vec<_>>();
            if matching.len() != 1 {
                return None;
            }
            let selected = if self.contextual.contains(provider) {
                self.account(matching[0], provider)?
                    .iter()
                    .find(|m| &m.id == id)?
                    .clone()
            } else {
                project(model?, &record.provider)
            };
            return Some(self.profiled(selected, &record.provider, saved, Some(matching[0])));
        }
        Some(self.profiled(
            project(model?, &record.provider),
            &record.provider,
            saved,
            None,
        ))
    }
    fn profiled(
        &self,
        mut model: model::Info,
        provider: &provider::Info,
        saved: &[credential::Info],
        selected: Option<&credential::Info>,
    ) -> model::Info {
        let integration = provider
            .integration_id
            .as_ref()
            .map(|i| i.as_lossless())
            .unwrap_or(&provider.id.0);
        let relevant = saved
            .iter()
            .filter(|c| c.integration_id() == integration)
            .collect::<Vec<_>>();
        let active = relevant
            .iter()
            .find(|c| c.active())
            .copied()
            .or_else(|| relevant.last().copied());
        let effective = selected.or(active);
        let contextual = self.contextual.contains(&provider.id);
        let enabled = model.enabled;
        if let Some(effective) = effective {
            let contextual_model = self
                .account(effective, &provider.id)
                .and_then(|models| models.iter().find(|m| m.id == model.id));
            if let Some(contextual_model) = contextual_model {
                model = contextual_model.clone();
            }
            if contextual {
                model.enabled = contextual_model.is_some_and(|m| m.enabled);
            }
            model.enabled &= credential_matches_model(&model, effective);
        }
        model.profiles = Some(
            relevant
                .iter()
                .filter_map(|credential| {
                    if relevant
                        .iter()
                        .filter(|c| c.label() == credential.label())
                        .count()
                        != 1
                    {
                        return None;
                    }
                    let account_model = self
                        .account(credential, &provider.id)
                        .and_then(|models| models.iter().find(|m| m.id == model.id));
                    if !(if contextual {
                        account_model
                            .is_some_and(|m| m.enabled && credential_matches_model(m, credential))
                    } else {
                        enabled && credential_matches_model(&model, credential)
                    }) {
                        return None;
                    }
                    let variants = if contextual {
                        account_model.map(|m| m.variants.as_slice()).unwrap_or(&[])
                    } else {
                        &model.variants
                    };
                    Some(model::Profile {
                        name: model::ProfileName(credential.label().clone()),
                        active: active.is_some_and(|c| c.id() == credential.id()),
                        variants: Some(variants.iter().map(|v| v.id.clone()).collect()),
                        daybreak: account_model
                            .and_then(|m| m.daybreak.clone())
                            .filter(|v| !v.is_empty()),
                    })
                })
                .collect(),
        );
        if selected.is_none()
            && model.package.as_ref().and_then(LosslessString::as_str)
                == Some(auth::claude::sdk::PACKAGE)
        {
            model.enabled = false;
        }
        model
    }
    pub fn for_connection(
        &self,
        model: &model::Info,
        credential: Option<&credential::Info>,
    ) -> Option<model::Info> {
        let provider = self.provider(&model.provider_id);
        if !self.provider_permitted(&model.provider_id) {
            return None;
        }
        let account_models = credential.and_then(|c| self.account(c, &model.provider_id));
        if credential.is_some()
            && self.contextual.contains(&model.provider_id)
            && account_models.is_none()
        {
            return None;
        }
        let selected = match account_models {
            Some(models) => models.iter().find(|m| m.id == model.id)?,
            None => model,
        };
        if !selected.enabled
            || !self.model_runnable(selected)
            || credential.is_some_and(|credential| !credential_matches_model(selected, credential))
        {
            return None;
        }
        let mut resolved = if account_models.is_some() {
            selected.clone()
        } else {
            provider
                .map(|p| project(selected, p))
                .unwrap_or_else(|| selected.clone())
        };
        if resolved.cost.iter().all(|rate| rate.tier.is_some())
            && self.custom_accounting_model(&resolved)
        {
            let (rates, _) = self.accounting_costs(
                &resolved.provider_id,
                &resolved.id,
                Some(&resolved),
                None,
                credential.map(std::slice::from_ref).unwrap_or_default(),
            );
            resolved.cost = rates;
        }
        Some(resolved)
    }
    pub fn all(&self, saved: &[credential::Info]) -> Vec<model::Info> {
        let mut models = self
            .providers
            .iter()
            .filter(|record| {
                !record.provider.id.is_retired()
                    && !self.hides_antigravity_oauth(&record.provider.id)
            })
            .flat_map(|record| {
                let mut models = record.models.clone();
                for credential in saved {
                    for model in self.account(credential, &record.provider.id).unwrap_or(&[]) {
                        if !models.iter().any(|m| m.id == model.id) {
                            models.push(model.clone());
                        }
                    }
                }
                models
                    .into_iter()
                    .filter(|model| !model.provider_id.is_retired())
                    .map(|m| {
                        self.profiled(project(&m, &record.provider), &record.provider, saved, None)
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        models.sort_by(|a, b| b.time.released.get().total_cmp(&a.time.released.get()));
        models
    }
    pub fn available(&self, saved: &[credential::Info]) -> Vec<model::Info> {
        self.all(saved)
            .into_iter()
            .filter(|m| {
                self.provider(&m.provider_id)
                    .is_some_and(|p| self.provider_available(p, saved))
                    && self.model_runnable(m)
                    && (m.enabled || m.profiles.as_ref().is_some_and(|p| !p.is_empty()))
            })
            .collect()
    }
    pub fn default_model(&self, saved: &[credential::Info]) -> Option<model::Info> {
        if let Some(selection) = &self.default {
            if self
                .provider(&selection.provider_id)
                .is_some_and(|p| self.provider_available(p, saved))
                && let Some(model) = self.get(
                    &selection.provider_id,
                    &selection.id,
                    selection.profile.as_ref(),
                    saved,
                )
                && self.model_runnable(&model)
                && selection.profile.as_ref().map_or(model.enabled, |p| {
                    model
                        .profiles
                        .as_ref()
                        .is_some_and(|profiles| profiles.iter().any(|v| &v.name == p))
                })
            {
                return Some(model);
            }
            return None;
        }
        self.available(saved)
            .into_iter()
            .find(|m| m.enabled && super::picker::implicit_default(m))
    }
    pub fn default_selection(&self, saved: &[credential::Info]) -> Option<model::Ref> {
        if let Some(selection) = &self.default {
            return self
                .provider_policy_allows(&selection.provider_id)
                .then(|| selection.clone());
        }
        let model = self.default_model(saved)?;
        Some(model::Ref {
            variant: None,
            provider_id: model.provider_id,
            id: model.id,
            profile: None,
        })
    }
    pub fn small(&self, provider: &provider::Id, now: f64) -> Option<model::Info> {
        if !self.provider_permitted(provider) || self.hides_antigravity_oauth(provider) {
            return None;
        }
        let record = self.providers.iter().find(|p| &p.provider.id == provider)?;
        let candidates = record
            .models
            .iter()
            .filter(|m| {
                m.enabled
                    && m.status == "active".into()
                    && m.capabilities
                        .input
                        .iter()
                        .any(|s| s.as_str().is_some_and(|s| s.starts_with("text")))
                    && m.capabilities
                        .output
                        .iter()
                        .any(|s| s.as_str().is_some_and(|s| s.starts_with("text")))
                    && !m.cost.is_empty()
            })
            .map(|m| (m, (now - m.time.released.get()) / 2_592_000_000.0))
            .filter(|(m, age)| m.time.released.get() == 0.0 || *age <= 18.0)
            .collect::<Vec<_>>();
        let small = candidates
            .iter()
            .filter(|(m, _)| {
                format!(
                    "{} {} {}",
                    display(&m.id),
                    m.family.as_ref().map(display).unwrap_or_default(),
                    display(&m.name)
                )
                .to_lowercase()
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .any(|s| ["nano", "flash", "lite", "mini", "haiku", "small", "fast"].contains(&s))
            })
            .copied()
            .collect::<Vec<_>>();
        let pool = if small.is_empty() {
            &candidates
        } else {
            &small
        };
        let max_cost = pool
            .iter()
            .map(|(m, _)| m.cost[0].input.get() + m.cost[0].output.get())
            .fold(0.01_f64, f64::max);
        let max_age = pool.iter().map(|(_, age)| *age).fold(0.01_f64, f64::max);
        pool.iter()
            .min_by(|(a, aa), (b, ba)| {
                ((a.cost[0].input.get() + a.cost[0].output.get()) / max_cost * 0.8
                    + aa / max_age * 0.2)
                    .total_cmp(
                        &((b.cost[0].input.get() + b.cost[0].output.get()) / max_cost * 0.8
                            + ba / max_age * 0.2),
                    )
            })
            .map(|(m, _)| project(m, &record.provider))
    }
    pub fn builtin_disabled(&self, id: &str) -> bool {
        self.disabled_builtins.contains(id)
    }
    pub fn configure(&mut self, documents: &[JsonValue]) -> Result<(), models_dev::Error> {
        let mut configured = self.clone();
        configured.antigravity_route = crate::tools::builtin::antigravity::Route::Acp;
        configured.anthropic_route = auth::claude::Route::default();
        let context_window_tokens = configured.effective_context_window_tokens();
        for record in &mut configured.providers {
            cap_context_window(&mut record.models, context_window_tokens);
        }
        for account in &mut configured.accounts {
            cap_context_window(&mut account.models, context_window_tokens);
        }
        let entries = documents
            .iter()
            .map(|info| super::config::Entry::Document {
                path: None,
                info: info.clone(),
            })
            .collect::<Vec<_>>();
        let builtins =
            crate::extension::plugin::disabled_from_entries(&entries, std::path::Path::new(""));
        let mut statements = Vec::new();
        for document in documents.iter().rev() {
            let Some(policies) = field(document, "experimental").and_then(|v| field(v, "policies"))
            else {
                continue;
            };
            for rule in Vec::<ycoding_schema::permission::Rule>::decode(policies)? {
                statements.push(Statement {
                    action: rule.action,
                    resource: rule.resource,
                    effect: match rule.effect.0.as_str() {
                        Some("allow") => PolicyEffect::Allow,
                        Some("deny") => PolicyEffect::Deny,
                        _ => {
                            return Err(models_dev::Error::InvalidSource);
                        }
                    },
                });
            }
        }
        configured.policy.load(statements);
        for document in documents {
            if let Some(selection) = field(document, "model") {
                configured.default = Some(selection_ref(selection)?);
            }
            let Some(JsonValue::Object(providers)) = field(document, "providers") else {
                continue;
            };
            for (id, item) in providers.iter() {
                let provider_id = provider::Id(id.clone());
                if provider_id.is_retired_route() {
                    continue;
                }
                if provider_id.0.as_str() == Some(crate::tools::builtin::antigravity::PROVIDER_ID)
                    && let Some(route) = field(item, "route")
                        .and_then(models_dev::text)
                        .and_then(crate::tools::builtin::antigravity::Route::parse)
                {
                    configured.antigravity_route = route;
                }
                if provider_id.0.as_str() == Some(auth::claude::PROVIDER_ID)
                    && let Some(route) = field(item, "route")
                        .and_then(models_dev::text)
                        .and_then(auth::claude::Route::parse)
                {
                    configured.anthropic_route = route;
                }
                if !configured
                    .providers
                    .iter()
                    .any(|p| p.provider.id == provider_id)
                {
                    configured.providers.push(ProviderRecord {
                        provider: provider::Info::decode(&object(&[
                            ("id", id.encode()),
                            ("name", id.encode()),
                            ("package", "".encode()),
                        ]))?,
                        models: vec![],
                        environment: vec![],
                    });
                }
                let record = configured
                    .providers
                    .iter_mut()
                    .find(|p| p.provider.id == provider_id)
                    .expect("inserted provider");
                let mut encoded = record.provider.encode();
                apply_fields(
                    &mut encoded,
                    item,
                    &["name", "package", "settings", "headers", "body"],
                );
                record.provider = provider::Info::decode(&encoded)?;
                if (provider_id.0.as_str() == Some("openai")
                    || !configured.upstream.contains(&provider_id)
                        && provider_id
                            .0
                            .as_str()
                            .is_some_and(|id| !routing::BUILTIN_PROVIDER_IDS.contains(&id)))
                    && !provider_id.is_retired_route()
                    && provider_id.0.as_str() != Some("ycoding")
                    && routing::family(&record.provider.package)
                        == Ok(routing::ProviderFamily::Compatible)
                    && record
                        .provider
                        .overlays
                        .settings
                        .as_ref()
                        .and_then(|settings| get(&settings.0, "baseURL"))
                        .and_then(models_dev::text)
                        .and_then(|base| url::Url::parse(base).ok())
                        .is_some_and(|url| {
                            matches!(url.scheme(), "http" | "https") && url.has_host()
                        })
                {
                    configured.compatible_endpoints.insert(provider_id.clone());
                } else {
                    configured.compatible_endpoints.remove(&provider_id);
                }
                if record.provider.integration_id.is_none()
                    && (super::model::family(&record.provider.package).is_ok()
                        || field(item, "env").is_some())
                {
                    record.provider.integration_id =
                        Some(ycoding_schema::integration::Id::new(id.clone())?);
                }
                if let Some(JsonValue::Array(environment)) = field(item, "env") {
                    record.environment = environment
                        .iter()
                        .map(LosslessString::decode)
                        .collect::<Result<_, _>>()?;
                }
                if let Some(JsonValue::Object(models)) = field(item, "models") {
                    for (id, config) in models.iter() {
                        if !record.models.iter().any(|m| &m.id == id) {
                            configured
                                .configured_models
                                .insert((provider_id.clone(), id.clone()));
                            record
                                .models
                                .push(empty_model(provider_id.clone(), id.clone())?);
                        }
                        let model = record
                            .models
                            .iter_mut()
                            .find(|m| &m.id == id)
                            .expect("inserted model");
                        apply_model(model, config)?;
                    }
                }
            }
        }
        for account in &mut configured.accounts {
            for model in &mut account.models {
                let claude_acp = model.package.as_ref().and_then(LosslessString::as_str)
                    == Some(auth::claude::sdk::PACKAGE);
                if !claude_acp {
                    for document in documents {
                        if let Some(provider) = field(document, "providers")
                            .and_then(|v| field_lossless(v, &account.provider.0))
                        {
                            let mut encoded = model.encode();
                            apply_fields(
                                &mut encoded,
                                provider,
                                &["package", "settings", "headers", "body"],
                            );
                            *model = model::Info::decode(&encoded)?;
                        }
                    }
                }
                for document in documents {
                    if let Some(config) = field(document, "providers")
                        .and_then(|v| field_lossless(v, &account.provider.0))
                        .and_then(|v| field(v, "models"))
                        .and_then(|v| field_lossless(v, &model.id))
                    {
                        if claude_acp {
                            apply_claude_acp_model(model, config)?;
                        } else {
                            apply_model(model, config)?;
                        }
                    }
                }
            }
        }
        configured.apply_builtins(&builtins)?;
        *self = configured;
        self.updated();
        Ok(())
    }
    fn effective_context_window_tokens(&self) -> i64 {
        if self.context_window_tokens > 0 {
            self.context_window_tokens
        } else {
            super::config::DEFAULT_MODEL_CONTEXT_WINDOW_TOKENS
        }
    }
    pub fn settle_builtins(
        &mut self,
        builtins: &crate::extension::plugin::Builtins,
    ) -> Result<(), models_dev::Error> {
        self.apply_builtins(builtins)?;
        self.updated();
        Ok(())
    }
    fn apply_builtins(
        &mut self,
        builtins: &crate::extension::plugin::Builtins,
    ) -> Result<(), models_dev::Error> {
        self.disabled_builtins = builtins.disabled.clone();
        for item in std::mem::take(&mut self.generated) {
            let models = match &item.account {
                None => self
                    .providers
                    .iter_mut()
                    .find(|record| record.provider.id == item.provider)
                    .map(|record| &mut record.models),
                Some((credential, generation)) => self
                    .accounts
                    .iter_mut()
                    .find(|account| {
                        &account.credential == credential
                            && account.generation == *generation
                            && account.provider == item.provider
                    })
                    .map(|account| &mut account.models),
            };
            if let Some(model) = models
                .into_iter()
                .flatten()
                .find(|model| model.id == item.model)
            {
                model.variants.retain(|variant| *variant != item.variant);
            }
        }
        if builtins.is_disabled("ycoding.variant") {
            return Ok(());
        }
        for record in &mut self.providers {
            for model in &mut record.models {
                for variant in variants::generate(model, &record.provider.package)? {
                    self.generated.push(Generated {
                        account: None,
                        provider: record.provider.id.clone(),
                        model: model.id.clone(),
                        variant,
                    });
                }
            }
        }
        for account in &mut self.accounts {
            let package = self
                .providers
                .iter()
                .find(|record| record.provider.id == account.provider)
                .map(|record| record.provider.package.clone())
                .unwrap_or_default();
            for model in &mut account.models {
                for variant in variants::generate(model, &package)? {
                    self.generated.push(Generated {
                        account: Some((account.credential.clone(), account.generation)),
                        provider: account.provider.clone(),
                        model: model.id.clone(),
                        variant,
                    });
                }
            }
        }
        Ok(())
    }

    fn updated(&self) {
        if self
            .event_source
            .emit(crate::event_feed::Data::CatalogUpdated(Box::new(
                ycoding_schema::catalog::Empty,
            )))
            .is_err()
        {
            eprintln!("Catalog event publication failed");
        }
    }
}

fn cap_context_window(models: &mut [model::Info], limit: i64) {
    for model in models {
        if model.limit.context.get() > limit {
            model.limit.context = ycoding_schema::schema::Int::new(limit)
                .expect("configured context window is a positive integer");
        }
        let input_cap = if model.limit.context.get() > 0 {
            model.limit.context.get()
        } else {
            limit
        };
        if let Some(input) = model.limit.input
            && input.get() > input_cap
        {
            model.limit.input = Some(
                ycoding_schema::schema::Int::new(input_cap)
                    .expect("configured context window is a positive integer"),
            );
        }
    }
}

pub(crate) fn credential_matches_model(model: &model::Info, credential: &credential::Info) -> bool {
    if model.package.as_ref().and_then(LosslessString::as_str) == Some(auth::claude::sdk::PACKAGE) {
        return credential.integration_id().as_str() == Some("anthropic")
            && credential
                .secret()
                .domain()
                .ok()
                .is_some_and(|value| auth::claude::credential_source(&value).is_some());
    }
    !matches!(
        model
            .package
            .as_ref()
            .and_then(|package| routing::family(package).ok()),
        Some(routing::ProviderFamily::Compatible | routing::ProviderFamily::Google)
    ) || matches!(
        credential.secret().domain(),
        Ok(ycoding_schema::credential::Value::Key(_))
    )
}

fn selection_ref(value: &JsonValue) -> Result<model::Ref, models_dev::Error> {
    let JsonValue::Object(mut value) = value.clone() else {
        return Err(models_dev::Error::InvalidSource);
    };
    let id = get(&value, "model")
        .cloned()
        .ok_or(models_dev::Error::InvalidSource)?;
    value.insert("id".into(), id);
    Ok(model::Ref::decode(&JsonValue::Object(value))?)
}
fn apply_model(model: &mut model::Info, config: &JsonValue) -> Result<(), models_dev::Error> {
    let mut encoded = model.encode();
    apply_fields(
        &mut encoded,
        config,
        &[
            "family",
            "name",
            "modelID",
            "api",
            "package",
            "settings",
            "headers",
            "body",
            "capabilities",
            "limit",
        ],
    );
    if let Some(JsonValue::Bool(disabled)) = field(config, "disabled") {
        set(&mut encoded, "enabled", JsonValue::Bool(!disabled));
    }
    if let Some(cost) = field(config, "cost") {
        apply_cost(&mut encoded, cost);
    }
    if let Some(JsonValue::Array(variants)) = field(config, "variants") {
        let mut existing = model
            .variants
            .iter()
            .map(DomainEncode::encode)
            .collect::<Vec<_>>();
        for variant in variants {
            let id = field(variant, "id").ok_or(models_dev::Error::InvalidSource)?;
            if let Some(current) = existing.iter_mut().find(|v| field(v, "id") == Some(id)) {
                apply_fields(current, variant, &["settings", "headers", "body"]);
            } else {
                existing.push(variant.clone());
            }
        }
        set(&mut encoded, "variants", JsonValue::Array(existing));
    }
    *model = model::Info::decode(&encoded)?;
    Ok(())
}
fn apply_claude_acp_model(
    model: &mut model::Info,
    config: &JsonValue,
) -> Result<(), models_dev::Error> {
    let mut encoded = model.encode();
    apply_fields(&mut encoded, config, &["name", "limit"]);
    if let Some(JsonValue::Bool(disabled)) = field(config, "disabled") {
        set(&mut encoded, "enabled", JsonValue::Bool(!disabled));
    }
    if let Some(cost) = field(config, "cost") {
        apply_cost(&mut encoded, cost);
    }
    *model = model::Info::decode(&encoded)?;
    Ok(())
}
fn apply_cost(encoded: &mut JsonValue, cost: &JsonValue) {
    let costs = match cost {
        JsonValue::Array(costs) => costs.clone(),
        cost => vec![cost.clone()],
    };
    let costs = costs
        .into_iter()
        .map(|mut cost| {
            let cache = field(&cost, "cache")
                .cloned()
                .unwrap_or_else(|| object(&[]));
            let cache = merge_json(
                &object(&[("read", 0.0.encode()), ("write", 0.0.encode())]),
                &cache,
            );
            set(&mut cost, "cache", cache);
            cost
        })
        .collect();
    set(encoded, "cost", JsonValue::Array(costs));
}
fn apply_fields(target: &mut JsonValue, source: &JsonValue, keys: &[&str]) {
    for key in keys {
        if let Some(value) = field(source, key) {
            let next = if *key == "headers" {
                match (field(target, key), value) {
                    (Some(JsonValue::Object(left)), JsonValue::Object(right)) => {
                        JsonValue::Object(merge_headers(left, right))
                    }
                    _ => value.clone(),
                }
            } else if ["settings", "body", "capabilities", "limit"].contains(key) {
                field(target, key)
                    .map(|base| merge_json(base, value))
                    .unwrap_or_else(|| value.clone())
            } else {
                value.clone()
            };
            set(target, key, next);
        }
    }
}
pub fn project(model: &model::Info, provider: &provider::Info) -> model::Info {
    let mut model = model.clone();
    model.package = model.package.or_else(|| Some(provider.package.clone()));
    model.settings = merge_settings(provider.overlays.settings.as_ref(), model.settings.as_ref());
    model.body = merge_settings(provider.overlays.body.as_ref(), model.body.as_ref());
    model.headers = match (&provider.overlays.headers, &model.headers) {
        (Some(a), Some(b)) => Some(merge_headers(a, b)),
        (Some(a), None) => Some(a.clone()),
        _ => model.headers,
    };
    model
}
pub fn merge_settings(
    base: Option<&provider::Settings>,
    overlay: Option<&provider::Settings>,
) -> Option<provider::Settings> {
    match (base, overlay) {
        (Some(a), Some(b)) => match merge_json(&a.encode(), &b.encode()) {
            JsonValue::Object(object) => Some(provider::Settings(object)),
            _ => unreachable!(),
        },
        (Some(a), None) => Some(a.clone()),
        (None, Some(b)) => Some(b.clone()),
        _ => None,
    }
}
pub fn merge_json(base: &JsonValue, overlay: &JsonValue) -> JsonValue {
    let (JsonValue::Object(base), JsonValue::Object(overlay)) = (base, overlay) else {
        return overlay.clone();
    };
    let mut result = base.clone();
    for (key, value) in overlay.iter() {
        result.insert(
            key.clone(),
            base.get(key)
                .map(|v| merge_json(v, value))
                .unwrap_or_else(|| value.clone()),
        );
    }
    JsonValue::Object(result)
}
pub fn merge_headers(base: &JsonObject, overlay: &JsonObject) -> JsonObject {
    let mut entries: Vec<(LosslessString, LosslessString, JsonValue)> = vec![];
    for (key, value) in base.iter().chain(overlay.iter()) {
        let lower = lowercase(key);
        if let Some(existing) = entries.iter_mut().find(|entry| entry.0 == lower) {
            existing.1 = key.clone();
            existing.2 = value.clone();
            continue;
        }
        entries.push((lower, key.clone(), value.clone()));
    }
    let mut result = JsonObject::new();
    for (_, key, value) in entries {
        result.insert(key, value);
    }
    result
}
pub(crate) fn empty_model(
    provider: provider::Id,
    id: LosslessString,
) -> Result<model::Info, models_dev::Error> {
    Ok(model::Info::decode(&object(&[
        ("providerID", provider.encode()),
        ("id", id.encode()),
        ("modelID", id.encode()),
        ("name", id.encode()),
        (
            "capabilities",
            object(&[
                ("tools", false.encode()),
                ("input", JsonValue::Array(vec![])),
                ("output", JsonValue::Array(vec![])),
            ]),
        ),
        ("variants", JsonValue::Array(vec![])),
        ("time", object(&[("released", 0.0.encode())])),
        ("cost", JsonValue::Array(vec![])),
        ("status", "active".encode()),
        ("enabled", true.encode()),
        (
            "limit",
            object(&[("context", 0.0.encode()), ("output", 0.0.encode())]),
        ),
    ]))?)
}
pub(crate) fn get<'a>(object: &'a JsonObject, key: &str) -> Option<&'a JsonValue> {
    object.get(&key.into())
}
pub(crate) fn field<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    field_lossless(value, &key.into())
}
pub(crate) fn field_lossless<'a>(
    value: &'a JsonValue,
    key: &LosslessString,
) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(object) => object.get(key),
        _ => None,
    }
}
pub(crate) fn object(entries: &[(&str, JsonValue)]) -> JsonValue {
    let mut result = JsonObject::new();
    for (key, value) in entries {
        result.insert((*key).into(), value.clone());
    }
    JsonValue::Object(result)
}
pub(crate) fn set(value: &mut JsonValue, key: &str, entry: JsonValue) {
    if let JsonValue::Object(object) = value {
        object.insert(key.into(), entry);
    }
}
fn display(value: &LosslessString) -> String {
    String::from_utf16_lossy(&value.code_units().collect::<Vec<_>>())
}
fn lowercase(value: &LosslessString) -> LosslessString {
    LosslessString::from_utf16(
        char::decode_utf16(value.code_units())
            .flat_map(|c| match c {
                Ok(c) => c
                    .to_lowercase()
                    .collect::<String>()
                    .encode_utf16()
                    .collect::<Vec<_>>(),
                Err(error) => vec![error.unpaired_surrogate()],
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::Catalog;
    use crate::tools::builtin::antigravity::{PROVIDER_ID, Route};
    use ycoding_schema::{model, parse_json, provider};

    fn antigravity_ref(id: &str) -> model::Ref {
        model::Ref {
            provider_id: provider::Id(PROVIDER_ID.into()),
            id: id.into(),
            variant: None,
            profile: None,
        }
    }

    #[test]
    fn antigravity_cli_models_price_from_configured_cost_then_first_party_catalog() {
        let mut catalog = Catalog::new(Vec::new());
        catalog
            .configure(&[parse_json(
                r#"{"providers":{
                    "google":{"models":{
                        "gemini-4-neon":{"cost":{"input":3,"output":15,"cache":{"read":0.15}}},
                        "gemini-4-carbon":{"cost":{"input":4,"output":20,"cache":{"read":0.2}}}
                    }},
                    "anthropic":{"models":{"claude-sonnet-4-6":{"cost":{"input":3,"output":15,"cache":{"read":0.3,"write":3.75}}}}},
                    "antigravity":{"models":{"gemini-4-carbon":{"cost":{"input":1,"output":2}}}}
                }}"#,
            )
            .unwrap()])
            .unwrap();
        let price = |id: &str| {
            catalog
                .antigravity_cost(&id.into())
                .iter()
                .map(|cost| {
                    (
                        cost.input.get(),
                        cost.output.get(),
                        cost.cache.read.get(),
                        cost.cache.write.get(),
                    )
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(price("gemini-4-neon"), [(3.0, 15.0, 0.15, 0.0)]);
        assert_eq!(price("gemini-4-carbon"), [(1.0, 2.0, 0.0, 0.0)]);
        assert_eq!(price("claude-sonnet-4-6"), [(3.0, 15.0, 0.3, 3.75)]);
        assert!(price("gemini-4-hydrogen").is_empty());
        assert!(price("mystery-model").is_empty());
    }

    #[test]
    fn antigravity_defaults_to_acp_hiding_oauth_while_preserving_policy_checks() {
        let mut catalog = Catalog::new(Vec::new());
        let antigravity = provider::Id(PROVIDER_ID.into());
        catalog.set_connected(PROVIDER_ID.into(), true);

        assert_eq!(catalog.antigravity_route(), Route::Acp);
        assert!(catalog.uses_antigravity_acp(&antigravity_ref("gemini-4-neon")));
        assert!(catalog.provider(&antigravity).is_none());
        assert!(!catalog.provider_runnable(&antigravity));
        assert!(
            catalog
                .get(&antigravity, &"gemini-4-neon".into(), None, &[])
                .is_none()
        );
        assert!(catalog.all(&[]).is_empty());
        assert!(catalog.available_providers(&[]).is_empty());
        assert!(catalog.available(&[]).is_empty());
        assert!(catalog.default_model(&[]).is_none());
        assert!(catalog.default_selection(&[]).is_none());

        assert!(catalog.provider_policy_allows(&antigravity));
        catalog.set_disabled(&antigravity, true);
        assert!(!catalog.provider_policy_allows(&antigravity));
        catalog.set_disabled(&antigravity, false);
        assert!(catalog.provider_policy_allows(&antigravity));
        catalog
            .configure(&[parse_json(
                r#"{"experimental":{"policies":[{"action":"provider.use","resource":"antigravity","effect":"deny"}]}}"#,
            )
            .unwrap()])
            .unwrap();
        assert!(!catalog.provider_policy_allows(&antigravity));
    }

    #[test]
    fn antigravity_route_switches_between_acp_and_oauth_without_corrupting_builtin() {
        let mut catalog = Catalog::new(Vec::new());
        let antigravity = provider::Id(PROVIDER_ID.into());
        catalog.set_connected(PROVIDER_ID.into(), true);

        catalog
            .configure(&[parse_json(r#"{"providers":{"antigravity":{"route":"acp"}}}"#).unwrap()])
            .unwrap();
        assert_eq!(catalog.antigravity_route(), Route::Acp);
        assert!(catalog.provider(&antigravity).is_none());

        catalog
            .configure(&[parse_json(r#"{"providers":{"antigravity":{"route":"oauth"}}}"#).unwrap()])
            .unwrap();
        assert_eq!(catalog.antigravity_route(), Route::OAuth);
        assert!(!catalog.uses_antigravity_acp(&antigravity_ref("gemini-4-neon")));
        let info = catalog.provider(&antigravity).unwrap();
        assert_eq!(info.name.as_str(), Some("Antigravity"));
        assert_eq!(
            info.package.as_str(),
            Some(ycoding_ai::google_interactions::PACKAGE)
        );
        assert_eq!(
            info.integration_id
                .as_ref()
                .and_then(|id| id.as_lossless().as_str()),
            Some(PROVIDER_ID)
        );
        assert!(catalog.provider_runnable(&antigravity));
        assert!(
            catalog
                .get(&antigravity, &"gemini-4-neon".into(), None, &[])
                .is_some()
        );
        assert_eq!(catalog.available_providers(&[]).len(), 1);
        assert!(!catalog.available(&[]).is_empty());

        catalog.set_antigravity_route(Route::Acp);
        assert_eq!(catalog.antigravity_route(), Route::Acp);
        assert!(catalog.provider(&antigravity).is_none());
        assert!(!catalog.provider_runnable(&antigravity));
        assert!(catalog.available_providers(&[]).is_empty());
        assert!(catalog.available(&[]).is_empty());

        catalog.set_antigravity_route(Route::OAuth);
        assert_eq!(catalog.antigravity_route(), Route::OAuth);
        catalog.configure(&[]).unwrap();
        assert_eq!(catalog.antigravity_route(), Route::Acp);
    }

    #[test]
    fn antigravity_reported_capacity_uses_the_configured_context_window() {
        let mut catalog = Catalog::new(Vec::new());
        catalog
            .configure(&[parse_json(
                r#"{"providers":{"antigravity":{"models":{"gemini-4-neon":{"limit":{"context":400000}}}}}}"#,
            )
            .unwrap()])
            .unwrap();

        assert_eq!(
            catalog.effective_context_window(
                &provider::Id(PROVIDER_ID.into()),
                &"gemini-4-neon".into(),
                1_048_576,
            ),
            400_000
        );
    }

    #[test]
    fn anthropic_route_defaults_to_oauth_and_keeps_provider_visible() {
        use crate::resources::auth::claude::{
            PROVIDER_ID as ANTHROPIC_ID, Route as AnthropicRoute,
        };

        let raw = parse_json(include_str!(
            "../../../tests/fixtures/model-catalog/models-dev-reasoning.json"
        ))
        .unwrap();
        let mut catalog = Catalog::new(super::models_dev::normalize(&raw).unwrap());
        let anthropic = provider::Id(ANTHROPIC_ID.into());

        assert_eq!(catalog.anthropic_route(), AnthropicRoute::OAuth);
        assert!(!catalog.uses_anthropic_acp());
        assert!(catalog.provider(&anthropic).is_some());

        catalog
            .configure(&[parse_json(r#"{"providers":{"anthropic":{"route":"acp"}}}"#).unwrap()])
            .unwrap();
        assert_eq!(catalog.anthropic_route(), AnthropicRoute::Acp);
        assert!(catalog.uses_anthropic_acp());
        assert!(catalog.provider(&anthropic).is_some());

        catalog
            .configure(&[parse_json(r#"{"providers":{"anthropic":{"route":"oauth"}}}"#).unwrap()])
            .unwrap();
        assert_eq!(catalog.anthropic_route(), AnthropicRoute::OAuth);
        assert!(!catalog.uses_anthropic_acp());

        catalog.set_anthropic_route(AnthropicRoute::Acp);
        assert_eq!(catalog.anthropic_route(), AnthropicRoute::Acp);
        assert!(catalog.uses_anthropic_acp());
        catalog.configure(&[]).unwrap();
        assert_eq!(catalog.anthropic_route(), AnthropicRoute::OAuth);
        assert!(!catalog.uses_anthropic_acp());
    }
}
