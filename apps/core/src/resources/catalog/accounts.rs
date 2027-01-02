use super::{
    Catalog, DiscoveryDiagnostic, ProviderRecord, field,
    models_dev::{self, text},
    object, project, set,
};
use crate::resources::{auth, credential};
use std::collections::BTreeMap;
use ycoding_schema::{DomainDecode, DomainEncode, JsonValue, model, provider};

#[derive(Clone)]
enum InventoryEntry {
    Provider(ProviderRecord),
    AccountOnly {
        provider: provider::Id,
        models: Vec<model::Info>,
    },
}

#[derive(Clone)]
struct Inventory {
    selected: credential::Info,
    anthropic_route: Option<auth::claude::Route>,
    entries: Vec<InventoryEntry>,
}

#[derive(Clone)]
pub struct AccountCatalog {
    pub preparation: auth::Preparation,
    pub claude: Option<auth::claude::Store>,
    pub environment: BTreeMap<String, String>,
    pub endpoints: BTreeMap<String, String>,
    http: crate::exec::HttpClient,
    accounts: Vec<Inventory>,
    source: Option<String>,
    next_reconcile: i64,
    configured: Option<(String, Catalog, Vec<DiscoveryDiagnostic>, i64)>,
}
impl AccountCatalog {
    pub fn new(
        preparation: auth::Preparation,
        environment: BTreeMap<String, String>,
    ) -> Result<Self, models_dev::Error> {
        Ok(Self {
            preparation,
            environment,
            claude: None,
            endpoints: BTreeMap::new(),
            http: crate::exec::HttpClient::new(|| {
                crate::exec::http_client_builder()
                    .use_rustls_default()
                    .no_proxy()
                    .redirect(cyper::redirect::Policy::none())
                    .build()
            }),
            accounts: Vec::new(),
            source: None,
            next_reconcile: 0,
            configured: None,
        })
    }
    pub fn seed(
        &self,
        catalog: &mut Catalog,
        credentials: &credential::Service,
    ) -> Result<(), models_dev::Error> {
        let saved = credentials.all().map_err(|_| models_dev::Error::Storage)?;
        let anthropic_route = catalog.anthropic_route();
        for inventory in &self.accounts {
            if inventory
                .anthropic_route
                .is_some_and(|route| route != anthropic_route)
            {
                continue;
            }
            if !saved.iter().any(|current| {
                current.id() == inventory.selected.id()
                    && current.account_generation() == inventory.selected.account_generation()
                    && (current.integration_id().as_str() != Some(auth::grok::INTEGRATION)
                        || current.generation() == inventory.selected.generation())
            }) {
                continue;
            }
            for entry in &inventory.entries {
                match entry {
                    InventoryEntry::Provider(record) => {
                        publish(catalog, &inventory.selected, record.clone());
                    }
                    InventoryEntry::AccountOnly { provider, models } => {
                        catalog.account_update(
                            &inventory.selected,
                            provider.clone(),
                            models.clone(),
                        );
                    }
                }
            }
        }
        let openai = provider::Id("openai".into());
        catalog.accounts.retain(|account| {
            saved.iter().any(|selected| {
                selected.id() == &account.credential
                    && selected.account_generation() == account.generation
            })
        });
        if let Some(record) = catalog
            .providers
            .iter()
            .find(|record| record.provider.id == openai)
            .cloned()
        {
            for selected in saved
                .iter()
                .filter(|selected| selected.integration_id().as_str() == Some("openai"))
            {
                let value = selected
                    .secret()
                    .domain()
                    .map_err(|_| models_dev::Error::Storage)?;
                let chatgpt = is_chatgpt(&value);
                let current = catalog.account(selected, &openai).map(<[_]>::to_vec);
                let models = current.unwrap_or_else(|| {
                    record
                        .models
                        .iter()
                        .filter(|model| {
                            model.id != "gpt-5-chat-latest".into()
                                && (!chatgpt
                                    || eligible(model.model_id.as_str().unwrap_or(""))
                                        && model
                                            .body
                                            .as_ref()
                                            .and_then(|body| body.0.get(&"reasoning".into()))
                                            .and_then(|reasoning| field(reasoning, "mode"))
                                            .and_then(text)
                                            != Some("pro"))
                        })
                        .map(|model| {
                            let mut model = project(model, &record.provider);
                            model.daybreak = None;
                            model
                        })
                        .collect()
                });
                catalog.account_update(selected, openai.clone(), models);
            }
        }
        catalog.transform_providers(&self.environment)
    }
    pub async fn reconcile(
        &mut self,
        catalog: &mut Catalog,
        credentials: &credential::Service,
        now: i64,
        force: bool,
    ) -> Result<Vec<DiscoveryDiagnostic>, models_dev::Error> {
        let saved = credentials.all().map_err(|_| models_dev::Error::Storage)?;
        if let Some(claude) = &self.claude {
            claude.retain_discovery_errors(&saved);
        }
        let anthropic_route = catalog.anthropic_route();
        let source = fingerprint(&JsonValue::Array(
            saved
                .iter()
                .map(|selected| {
                    object(&[
                        ("id", selected.id().encode()),
                        ("generation", (selected.generation() as f64).encode()),
                        (
                            "accountGeneration",
                            (selected.account_generation() as f64).encode(),
                        ),
                    ])
                })
                .chain(self.environment.iter().map(|(name, value)| {
                    object(&[("env", name.encode()), ("value", value.encode())])
                }))
                .chain(std::iter::once(object(&[(
                    "anthropicRoute",
                    anthropic_route.as_str().encode(),
                )])))
                .collect(),
        ));
        if !force && self.source.as_ref() == Some(&source) && now < self.next_reconcile {
            self.seed(catalog, credentials)?;
            return Ok(Vec::new());
        }
        let baseline = catalog.clone();
        let mut next: Vec<Inventory> = self
            .accounts
            .iter()
            .filter(|account| {
                account
                    .anthropic_route
                    .is_some_and(|route| route != anthropic_route)
                    && saved.iter().any(|current| {
                        current.id() == account.selected.id()
                            && current.account_generation() == account.selected.account_generation()
                    })
            })
            .cloned()
            .collect();
        let mut diagnostics = Vec::new();
        let mut incomplete = false;
        for selected in &saved {
            let integration = selected.integration_id().as_str().unwrap_or("");
            if !matches!(
                integration,
                "openai" | "anthropic" | auth::grok::INTEGRATION
            ) {
                continue;
            }
            if !catalog.provider_permitted(&provider::Id(integration.into())) {
                continue;
            }
            if integration == auth::claude::PROVIDER_ID {
                let stored = selected.secret().domain();
                match stored {
                    Ok(stored) => {
                        let is_claude_managed = auth::claude::credential_source(&stored).is_some();
                        if is_claude_managed && anthropic_route == auth::claude::Route::Acp {
                            let baseline_models = baseline
                                .providers
                                .iter()
                                .find(|record| {
                                    record.provider.id.0.as_str() == Some(auth::claude::PROVIDER_ID)
                                })
                                .map(|record| record.models.as_slice())
                                .unwrap_or(&[]);
                            let discovered = match &self.claude {
                                Some(claude) => match claude.resolve_sdk() {
                                    Err(reason) => {
                                        claude
                                            .update_discovery_error(selected, Some(reason.into()));
                                        incomplete = true;
                                        Vec::new()
                                    }
                                    Ok(sdk) => match sdk
                                        .discover(claude.cli_source(), selected, baseline_models)
                                        .await
                                    {
                                        Ok(models) if !models.is_empty() => {
                                            claude.update_discovery_error(selected, None);
                                            models
                                        }
                                        Ok(_) => {
                                            claude.update_discovery_error(
                                                selected,
                                                Some("Claude Code model discovery found no models with verified catalog metadata".into()),
                                            );
                                            incomplete = true;
                                            Vec::new()
                                        }
                                        Err(err) => {
                                            claude.update_discovery_error(
                                                selected,
                                                Some(err.to_string()),
                                            );
                                            incomplete = true;
                                            Vec::new()
                                        }
                                    },
                                },
                                None => {
                                    incomplete = true;
                                    Vec::new()
                                }
                            };
                            if credentials.current_account(selected).is_ok() {
                                next.push(Inventory {
                                    selected: selected.clone(),
                                    anthropic_route: Some(anthropic_route),
                                    entries: vec![InventoryEntry::AccountOnly {
                                        provider: provider::Id(auth::claude::PROVIDER_ID.into()),
                                        models: discovered,
                                    }],
                                });
                            }
                            continue;
                        }
                        if is_claude_managed {
                            if let Some(claude) = &self.claude {
                                claude.update_discovery_error(selected, None);
                            }
                            if credentials.current_account(selected).is_ok() {
                                let entries = baseline
                                    .providers
                                    .iter()
                                    .find(|record| {
                                        record.provider.id.0.as_str()
                                            == Some(auth::claude::PROVIDER_ID)
                                    })
                                    .cloned()
                                    .map(|record| vec![InventoryEntry::Provider(record)])
                                    .unwrap_or_default();
                                next.push(Inventory {
                                    selected: selected.clone(),
                                    anthropic_route: Some(anthropic_route),
                                    entries,
                                });
                            }
                            continue;
                        }
                    }
                    Err(_) => {
                        diagnostics.push(DiscoveryDiagnostic {
                            provider_id: provider::Id(integration.into()),
                        });
                        if let Some(previous) = self.accounts.iter().find(|account| {
                            account.selected.id() == selected.id()
                                && account.selected.account_generation()
                                    == selected.account_generation()
                                && account.anthropic_route == Some(anthropic_route)
                        }) {
                            next.push(Inventory {
                                selected: selected.clone(),
                                anthropic_route: Some(anthropic_route),
                                entries: previous.entries.clone(),
                            });
                        }
                        continue;
                    }
                }
            }
            let route_tag = (integration == auth::claude::PROVIDER_ID).then_some(anthropic_route);
            let prepared = self
                .preparation
                .prepare_value(credentials, selected.clone(), now, self.claude.as_ref())
                .await;
            let loaded = match &prepared {
                Ok(prepared) => match prepared.domain() {
                    Ok(value) => self.discover(&baseline, selected, &value).await,
                    Err(_) => Err(models_dev::Error::Storage),
                },
                Err(_) => Err(models_dev::Error::Request),
            };
            match (loaded, credentials.current_account(selected)) {
                (Ok(entries), Ok(current))
                    if integration != auth::grok::INTEGRATION
                        || prepared.as_ref().ok() == Some(current.secret()) =>
                {
                    next.push(Inventory {
                        selected: current,
                        anthropic_route: route_tag,
                        entries,
                    })
                }
                _ => {
                    diagnostics.push(DiscoveryDiagnostic {
                        provider_id: provider::Id(integration.into()),
                    });
                    if integration == auth::grok::INTEGRATION {
                        continue;
                    }
                    if let Some(previous) = self.accounts.iter().find(|account| {
                        account.selected.id() == selected.id()
                            && account.selected.account_generation()
                                == selected.account_generation()
                            && account.anthropic_route == route_tag
                    }) {
                        next.push(Inventory {
                            selected: selected.clone(),
                            anthropic_route: route_tag,
                            entries: previous.entries.clone(),
                        });
                    }
                }
            }
        }
        self.accounts = next;
        self.source = Some(source);
        self.next_reconcile = if incomplete {
            now
        } else {
            now.saturating_add(60_000)
        };
        self.seed(catalog, credentials)?;
        catalog.transform_providers(&self.environment)?;
        Ok(diagnostics)
    }
    pub(crate) async fn configured(
        &mut self,
        snapshots: Vec<models_dev::Snapshot>,
        documents: &[JsonValue],
        credentials: &credential::Service,
        now: i64,
        force: bool,
        context_window_tokens: i64,
    ) -> Result<super::Composition, models_dev::Error> {
        let source = fingerprint(&object(&[
            (
                "snapshots",
                JsonValue::Array(
                    snapshots
                        .iter()
                        .map(|snapshot| {
                            object(&[
                                ("provider", snapshot.info.encode()),
                                (
                                    "models",
                                    JsonValue::Array(
                                        snapshot.models.iter().map(DomainEncode::encode).collect(),
                                    ),
                                ),
                            ])
                        })
                        .collect(),
                ),
            ),
            ("documents", JsonValue::Array(documents.to_vec())),
            (
                "contextWindowTokens",
                (context_window_tokens as f64).encode(),
            ),
            (
                "credentials",
                JsonValue::Array(
                    credentials
                        .all()
                        .map_err(|_| models_dev::Error::Storage)?
                        .iter()
                        .map(|selected| {
                            object(&[
                                ("id", selected.id().encode()),
                                ("generation", (selected.generation() as f64).encode()),
                                (
                                    "accountGeneration",
                                    (selected.account_generation() as f64).encode(),
                                ),
                            ])
                        })
                        .collect(),
                ),
            ),
        ]));
        if !force
            && let Some((previous, catalog, diagnostics, deadline)) = &self.configured
            && previous == &source
            && now < *deadline
        {
            return Ok(super::Composition {
                catalog: Catalog {
                    event_source: Default::default(),
                    ..catalog.clone()
                },
                diagnostics: diagnostics.clone(),
                degraded: Vec::new(),
            });
        }
        if self
            .configured
            .as_ref()
            .is_some_and(|(previous, _, _, _)| previous != &source)
        {
            self.source = None;
        }
        let composition = Catalog::compose_prepared(
            snapshots,
            documents,
            credentials,
            &self.preparation,
            self.claude.as_ref(),
            now,
            context_window_tokens,
        )
        .await?;
        if !composition.diagnostics.is_empty() || !composition.degraded.is_empty() {
            return Ok(composition);
        }
        self.configured = Some((
            source,
            Catalog {
                event_source: Default::default(),
                ..composition.catalog.clone()
            },
            composition.diagnostics.clone(),
            now.saturating_add(60_000),
        ));
        Ok(composition)
    }
    async fn discover(
        &self,
        baseline: &Catalog,
        selected: &credential::Info,
        value: &ycoding_schema::credential::Value,
    ) -> Result<Vec<InventoryEntry>, models_dev::Error> {
        let integration = selected
            .integration_id()
            .as_str()
            .ok_or(models_dev::Error::InvalidSource)?;
        let (token, metadata) = match value {
            ycoding_schema::credential::Value::Key(value) => {
                (value.key.as_str(), value.metadata.as_ref())
            }
            ycoding_schema::credential::Value::OAuth(value) => {
                (value.access.as_str(), value.metadata.as_ref())
            }
        };
        let token = token.ok_or(models_dev::Error::Request)?;
        if integration == auth::grok::INTEGRATION {
            if !auth::grok::valid_grant(Some(value)) {
                return Err(models_dev::Error::Request);
            }
            return Ok(vec![InventoryEntry::AccountOnly {
                provider: provider::Id(integration.into()),
                models: self.grok_models(token).await?,
            }]);
        }
        let Some(mut record) = baseline
            .providers
            .iter()
            .find(|record| record.provider.id.0 == integration.into())
            .cloned()
        else {
            return Ok(Vec::new());
        };
        if integration == "anthropic" {
            return Ok(vec![InventoryEntry::Provider(record)]);
        }
        record.models = record
            .models
            .iter()
            .filter(|model| {
                model.id != "gpt-5-chat-latest".into()
                    && (!is_chatgpt(value)
                        || eligible(model.model_id.as_str().unwrap_or(""))
                            && model
                                .body
                                .as_ref()
                                .and_then(|body| body.0.get(&"reasoning".into()))
                                .and_then(|reasoning| field(reasoning, "mode"))
                                .and_then(text)
                                != Some("pro"))
            })
            .map(|model| {
                let mut model = project(model, &record.provider);
                model.daybreak = None;
                model
            })
            .collect();
        if is_chatgpt(value)
            && let Some(account) = metadata
                .and_then(|metadata| metadata.get(&"accountID".into()))
                .and_then(text)
        {
            let base = self
                .endpoints
                .get("codex")
                .map(String::as_str)
                .unwrap_or(ycoding_ai::openai_codex::BASE_URL);
            let mut url = url::Url::parse(&format!("{base}/models"))
                .map_err(|_| models_dev::Error::InvalidSource)?;
            url.query_pairs_mut().append_pair(
                "client_version",
                ycoding_ai::openai_codex::CATALOG_CLIENT_VERSION,
            );
            let response = crate::exec::timeout(std::time::Duration::from_secs(3), async {
                json(
                    self.http
                        .get(url)
                        .map_err(|_| models_dev::Error::Request)?
                        .bearer_auth(token)
                        .map_err(|_| models_dev::Error::Request)?
                        .header("chatgpt-account-id", account)
                        .map_err(|_| models_dev::Error::Request)?
                        .header(
                            "User-Agent",
                            self.preparation
                                .providers
                                .as_ref()
                                .map(|context| format!("ycoding/{}", context.version))
                                .unwrap_or_else(|| {
                                    format!("ycoding/{}", env!("CARGO_PKG_VERSION"))
                                }),
                        )
                        .map_err(|_| models_dev::Error::Request)?
                        .send()
                        .await
                        .map_err(|_| models_dev::Error::Request)?,
                )
                .await
            })
            .await
            .ok()
            .and_then(Result::ok);
            for model in &mut record.models {
                model.daybreak = None;
            }
            if let Some(JsonValue::Array(models)) = response
                .as_ref()
                .and_then(|response| field(response, "models"))
            {
                for model in &mut record.models {
                    if let Some(row) = models
                        .iter()
                        .find(|row| field(row, "slug").and_then(text) == model.model_id.as_str())
                    {
                        persistent_effort(model, row);
                    }
                    let programs = models
                        .iter()
                        .find(|row| field(row, "slug").and_then(text) == model.model_id.as_str())
                        .and_then(|row| field(row, "available_access_programs"))
                        .and_then(|programs| field(programs, "cyber"));
                    if let Some(JsonValue::Array(programs)) = programs {
                        let mut encoded = model.encode();
                        let programs = programs
                            .iter()
                            .filter(|program| {
                                matches!(text(program), Some("daybreak_blue" | "daybreak_red"))
                            })
                            .cloned()
                            .collect::<Vec<_>>();
                        if !programs.is_empty() {
                            set(&mut encoded, "daybreak", JsonValue::Array(programs));
                            *model = ycoding_schema::model::Info::decode(&encoded)?;
                        }
                    }
                }
            }
        }
        Ok(vec![InventoryEntry::Provider(record)])
    }
    async fn grok_models(&self, token: &str) -> Result<Vec<model::Info>, models_dev::Error> {
        let base = self
            .endpoints
            .get(auth::grok::INTEGRATION)
            .map(String::as_str)
            .unwrap_or(ycoding_ai::grok::BASE_URL)
            .trim_end_matches('/');
        if base != ycoding_ai::grok::BASE_URL {
            let url = url::Url::parse(base).map_err(|_| models_dev::Error::InvalidSource)?;
            if url.scheme() != "http"
                || !matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))
                || url.path() != "/v1"
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return Err(models_dev::Error::InvalidSource);
            }
        }
        let get = |path: &'static str| async move {
            crate::exec::timeout(std::time::Duration::from_secs(10), async {
                let response = self
                    .http
                    .get(format!("{base}/{path}"))
                    .map_err(|_| models_dev::Error::Request)?
                    .bearer_auth(token)
                    .map_err(|_| models_dev::Error::Request)?
                    .header("Accept", "application/json")
                    .map_err(|_| models_dev::Error::Request)?
                    .header(
                        "User-Agent",
                        format!("ycoding/{}", env!("CARGO_PKG_VERSION")),
                    )
                    .map_err(|_| models_dev::Error::Request)?
                    .send()
                    .await
                    .map_err(|_| models_dev::Error::Request)?;
                if matches!(response.status().as_u16(), 401 | 403) {
                    return Ok(None);
                }
                json(response).await.map(Some)
            })
            .await
            .map_err(|_| models_dev::Error::Request)?
        };
        let (listed, described) = futures_util::join!(get("models"), get("language-models"));
        let listed = listed?.ok_or(models_dev::Error::Request)?;
        let metadata = match described {
            Ok(None) => return Err(models_dev::Error::Request),
            Ok(Some(value)) => Some(value),
            Err(_) => None,
        };
        Self::grok_inventory(&listed, metadata.as_ref())
    }

    fn grok_inventory(
        listed: &JsonValue,
        described: Option<&JsonValue>,
    ) -> Result<Vec<model::Info>, models_dev::Error> {
        let Some(JsonValue::Array(listed)) = field(listed, "data") else {
            return Err(models_dev::Error::InvalidSource);
        };
        let descriptions = described.and_then(|doc| match field(doc, "models") {
            Some(JsonValue::Array(rows)) => Some(rows.as_slice()),
            _ => None,
        });
        let described = descriptions.unwrap_or_default();
        let strings = |row: &JsonValue, name: &str| -> Vec<String> {
            match field(row, name) {
                Some(JsonValue::Array(values)) => {
                    values.iter().filter_map(text).map(str::to_owned).collect()
                }
                _ => Vec::new(),
            }
        };
        let provider = provider::Id(auth::grok::INTEGRATION.into());
        let mut models = Vec::new();
        for item in listed {
            let Some(id) = field(item, "id").and_then(text).filter(|id| !id.is_empty()) else {
                continue;
            };
            let direct = described
                .iter()
                .find(|row| field(row, "id").and_then(text) == Some(id));
            let row = direct.or_else(|| {
                let mut matches = described
                    .iter()
                    .filter(|row| strings(row, "aliases").iter().any(|alias| alias == id));
                let first = matches.next()?;
                matches.next().is_none().then_some(first)
            });
            let text_output = |source| {
                strings(source, "output_modalities")
                    .iter()
                    .any(|v| v == "text")
            };
            let known_text = field(item, "output_modalities").is_none() && id == "grok-4.7";
            let row = match row {
                Some(row) if text_output(row) => row,
                None if descriptions.is_none() && (text_output(item) || known_text) => item,
                _ => continue,
            };
            if models
                .iter()
                .any(|model: &model::Info| model.id.as_str() == Some(id))
            {
                continue;
            }
            let mut model = super::empty_model(provider.clone(), id.into())?;
            model.package = Some(ycoding_ai::grok::PACKAGE.into());
            if let Some(name) = [Some(item), direct]
                .into_iter()
                .flatten()
                .find_map(|source| {
                    ["display_name", "name"].into_iter().find_map(|key| {
                        field(source, key)
                            .and_then(text)
                            .map(str::trim)
                            .filter(|name| {
                                !model::grok_name_is_stale(name, id)
                                    && name.len() <= 128
                                    && !name.chars().any(char::is_control)
                            })
                    })
                })
            {
                model.name = name.into();
            }
            let reported = |key| field(item, key).or_else(|| field(row, key));
            let tokens = |key| {
                reported(key)
                    .and_then(|value| ycoding_schema::schema::Int::decode(value).ok())
                    .filter(|limit| limit.get() > 0)
            };
            if let Some(context) = tokens("context_length") {
                model.limit.context = context;
            }
            if let Some(output) = tokens("max_output_tokens") {
                model.limit.output = output;
            }
            let aliases = strings(row, "aliases");
            let levels = field(row, "id")
                .and_then(text)
                .into_iter()
                .chain(aliases.iter().map(String::as_str))
                .find_map(grok_efforts)
                .unwrap_or_default();
            model.variants = levels
                .iter()
                .map(|level| {
                    Ok(model::Variant {
                        id: (*level).into(),
                        settings: Some(provider::Settings::decode(&object(&[(
                            "providerOptions",
                            object(&[(
                                "openai",
                                object(&[("reasoningEffort", (*level).encode())]),
                            )]),
                        )]))?),
                        headers: None,
                        body: None,
                    })
                })
                .collect::<Result<_, models_dev::Error>>()?;
            model.capabilities.tools = matches!(
                reported("supports_function_calling"),
                Some(JsonValue::Bool(true))
            );
            model.capabilities.input = strings(row, "input_modalities")
                .into_iter()
                .filter(|kind| matches!(kind.as_str(), "text" | "image"))
                .map(Into::into)
                .collect();
            model.capabilities.output.push("text".into());
            models.push(model);
        }
        Ok(models)
    }
}
fn grok_efforts(id: &str) -> Option<&'static [&'static str]> {
    let family = id
        .rsplit_once('-')
        .filter(|(_, suffix)| suffix.len() == 4 && suffix.bytes().all(|b| b.is_ascii_digit()))
        .map_or(id, |(family, _)| family);
    match family {
        "grok-4.3" => Some(&["none", "low", "medium", "high", "xhigh"]),
        "grok-4.5" | "grok-4.6" | "grok-4.7" | "grok-4.20-multi-agent" => {
            Some(&["low", "medium", "high", "xhigh"])
        }
        _ => None,
    }
}

#[test]
fn grok_names_preserve_bundled_versions_and_routing_keys() {
    let snapshot: serde_json::Value = serde_json::from_slice(include_bytes!(
        "../../../../runtime/assets/models-dev.snapshot.json"
    ))
    .unwrap();
    let rows = snapshot["openrouter"]["models"].as_object().unwrap();
    let provider = provider::Id(auth::grok::INTEGRATION.into());
    for key in [
        "x-ai/grok-4.7",
        "x-ai/grok-4.20",
        "x-ai/grok-4.20-multi-agent",
    ] {
        let record = &rows[key];
        let id = record["id"]
            .as_str()
            .unwrap()
            .strip_prefix("x-ai/")
            .unwrap();
        let mut model = super::empty_model(provider.clone(), id.into()).unwrap();
        model.package = Some(ycoding_ai::grok::PACKAGE.into());
        assert_eq!(model.id.as_str(), Some(id));
        assert_eq!(model.model_id.as_str(), Some(id));
        assert_eq!(model.name.as_str(), record["name"].as_str());
        assert!(!model.capabilities.tools);
        assert!(matches!(
            crate::resources::model::from_catalog_model(&model, None),
            Err(crate::resources::model::Error::ProfileUnavailable)
        ));
    }
    let control =
        super::empty_model(provider::Id("openrouter".into()), "x-ai/grok-4.7".into()).unwrap();
    assert_eq!(control.name.as_str(), Some("x-ai/grok-4.7"));
}

#[test]
#[ignore = "requires existing redacted Grok profile discovery documents"]
fn grok_profile_inventory_preserves_selection() {
    let read = |key| {
        let path = std::env::var_os(key).expect("provide a redacted catalog document");
        let meta = std::fs::symlink_metadata(&path).unwrap();
        assert!(meta.is_file() && meta.len() <= 4 * 1024 * 1024);
        ycoding_schema::parse_json(&std::fs::read_to_string(path).unwrap()).unwrap()
    };
    let listed = read("YCODING_TEST_GROK_MODELS");
    let described = read("YCODING_TEST_GROK_LANGUAGE_MODELS");
    let models = AccountCatalog::grok_inventory(&listed, Some(&described)).unwrap();
    let without_metadata = AccountCatalog::grok_inventory(&listed, None).unwrap();
    assert!(
        without_metadata
            .iter()
            .any(|m| m.id.as_str() == Some("grok-4.7"))
    );
    let mut selected = models.iter().filter(|m| m.id.as_str() == Some("grok-4.7"));
    let model = selected.next().expect("profile must list Grok 4.7");
    assert!(selected.next().is_none());
    assert_eq!(model.provider_id.0.as_str(), Some("grok"));
    assert_eq!(model.model_id.as_str(), Some("grok-4.7"));
    assert_eq!(model.name.as_str(), Some("Grok 4.7"));
    assert!(
        model
            .variants
            .iter()
            .map(|v| v.id.as_str().unwrap())
            .eq(["low", "medium", "high", "xhigh"])
    );
}

#[test]
fn grok_efforts_follow_the_model_not_a_similar_prefix() {
    let levels = ["low", "medium", "high", "xhigh"];
    for id in [
        "grok-4.7",
        "grok-4.7-0709",
        "grok-4.6",
        "grok-4.5",
        "grok-4.20-multi-agent-0309",
    ] {
        assert_eq!(grok_efforts(id), Some(levels.as_slice()), "{id}");
    }
    assert_eq!(
        grok_efforts("grok-4.3").unwrap(),
        ["none", "low", "medium", "high", "xhigh"]
    );
    for id in [
        "grok-4.70",
        "grok-4.7-fast",
        "grok-4.20-0309-non-reasoning",
        "grok-code-fast-2",
    ] {
        assert!(grok_efforts(id).is_none(), "{id}");
    }
}

fn persistent_effort(model: &mut model::Info, row: &JsonValue) {
    let Some(JsonValue::Array(levels)) = field(row, "supported_reasoning_levels") else {
        return;
    };
    let persistent = crate::session::persistent::VARIANT;
    if !levels
        .iter()
        .any(|level| field(level, "effort").and_then(text) == Some(persistent))
    {
        model
            .variants
            .retain(|variant| variant.id.as_str() != Some(persistent));
        return;
    }
    let messages = field(row, "model_messages");
    let budget = messages.and_then(|messages| field(messages, "persistent_turn_budget"));
    let entries = [
        (
            "instructions",
            messages.and_then(|messages| field(messages, "persistent_instructions")),
        ),
        (
            "budgetInstructions",
            budget.and_then(|budget| field(budget, "instructions")),
        ),
        (
            "deadlineTemplate",
            budget.and_then(|budget| field(budget, "deadline_template")),
        ),
        (
            "budgetSeconds",
            budget.and_then(|budget| field(budget, "budget_seconds")),
        ),
        (
            "refreshSeconds",
            budget.and_then(|budget| field(budget, "refresh_interval_seconds")),
        ),
    ]
    .into_iter()
    .filter_map(|(key, value)| value.map(|value| (key, value.clone())))
    .collect::<Vec<_>>();
    for variant in &mut model.variants {
        if variant.id.as_str() == Some(persistent)
            && let Some(settings) = &mut variant.settings
        {
            settings.0.insert("persistentMode".into(), object(&entries));
        }
    }
}

fn fingerprint(value: &JsonValue) -> String {
    ring::digest::digest(
        &ring::digest::SHA256,
        ycoding_schema::stringify_json(value).as_bytes(),
    )
    .as_ref()
    .iter()
    .map(|byte| format!("{byte:02x}"))
    .collect()
}
fn publish(catalog: &mut Catalog, selected: &credential::Info, mut record: ProviderRecord) {
    catalog.cap_models_context_window(&mut record.models);
    let models = record
        .models
        .iter()
        .map(|model| project(model, &record.provider))
        .collect::<Vec<_>>();
    catalog.account_update(selected, record.provider.id.clone(), models);
    if let Some(existing) = catalog
        .providers
        .iter_mut()
        .find(|existing| existing.provider.id == record.provider.id)
    {
        existing.provider = record.provider;
        for model in record.models {
            if let Some(current) = existing
                .models
                .iter_mut()
                .find(|current| current.id == model.id)
            {
                *current = model;
            } else {
                existing.models.push(model);
            }
        }
    } else {
        catalog.providers.push(record);
    }
}
fn is_chatgpt(value: &ycoding_schema::credential::Value) -> bool {
    matches!(value,ycoding_schema::credential::Value::OAuth(value) if matches!(value.method_id.as_lossless().as_str(),Some("chatgpt-browser"|"chatgpt-headless")))
}
pub fn eligible(id: &str) -> bool {
    if matches!(
        id,
        "gpt-5.5" | "gpt-5.3-codex-spark" | "gpt-5.4" | "gpt-5.4-mini"
    ) {
        return true;
    }
    if matches!(id, "gpt-5.5-pro" | "gpt-5.6") {
        return false;
    }
    let Some(version) = id.strip_prefix("gpt-") else {
        return false;
    };
    let mut version = version.split('.');
    let major = version
        .next()
        .unwrap_or("")
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse::<u64>()
        .unwrap_or(0);
    let minor = version
        .next()
        .unwrap_or("")
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse::<u64>()
        .unwrap_or(0);
    major > 5 || major == 5 && minor > 4
}
async fn json(response: cyper::Response) -> Result<JsonValue, models_dev::Error> {
    if !response.status().is_success() {
        return Err(models_dev::Error::Request);
    }
    if response
        .content_length()
        .is_some_and(|length| length > 4 * 1024 * 1024)
    {
        return Err(models_dev::Error::InvalidSource);
    }
    use futures_util::StreamExt;
    let mut bytes = Vec::new();
    let mut stream = std::pin::pin!(response.bytes_stream());
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| models_dev::Error::Request)?;
        if chunk.len() > 4 * 1024 * 1024 - bytes.len() {
            return Err(models_dev::Error::InvalidSource);
        }
        bytes.extend_from_slice(&chunk);
    }
    ycoding_schema::parse_json(
        std::str::from_utf8(&bytes).map_err(|_| models_dev::Error::InvalidSource)?,
    )
    .map_err(|_| models_dev::Error::InvalidSource)
}

#[cfg(test)]
mod persistent_tests {
    use super::*;

    fn model() -> model::Info {
        let mut model = super::super::empty_model(
            ycoding_schema::provider::Id("openai".into()),
            "gpt-6.3-astra".into(),
        )
        .unwrap();
        model.variants = vec![model::Variant {
            id: "persistent".into(),
            settings: Some(
                provider::Settings::decode(&object(&[(
                    "reasoningEffort",
                    JsonValue::String("disabled".into()),
                )]))
                .unwrap(),
            ),
            headers: None,
            body: None,
        }];
        model
    }

    #[test]
    fn the_account_catalog_supplies_the_persistent_text_and_budget_or_withdraws_the_variant() {
        let row = ycoding_schema::parse_json(
            r#"{"slug":"gpt-6.3-astra","supported_reasoning_levels":[{"effort":"persistent"}],"model_messages":{"persistent_instructions":"account text","persistent_turn_budget":{"budget_seconds":3600}}}"#,
        )
        .unwrap();
        let mut listed = model();
        persistent_effort(&mut listed, &row);
        let settings = listed.variants[0].settings.as_ref().unwrap();
        let stored =
            ycoding_schema::stringify_json(settings.0.get(&"persistentMode".into()).unwrap());
        assert!(stored.contains("account text"), "{stored}");
        assert!(stored.contains("3600"), "{stored}");
        let row = ycoding_schema::parse_json(
            r#"{"slug":"gpt-6.3-astra","supported_reasoning_levels":[{"effort":"max"}]}"#,
        )
        .unwrap();
        let mut unlisted = model();
        persistent_effort(&mut unlisted, &row);
        assert!(unlisted.variants.is_empty());
    }
}
