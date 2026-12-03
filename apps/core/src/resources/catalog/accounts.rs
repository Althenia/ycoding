use super::{
    Catalog, DiscoveryDiagnostic, ProviderRecord, empty_model, field, merge_json,
    models_dev::{self, text},
    object, project, set,
};
use crate::resources::{auth, credential, cursor, model::UPSTREAM_PROVIDER_ID};
use std::collections::BTreeMap;
use ycoding_schema::{DomainDecode, DomainEncode, JsonValue, provider};

#[derive(Clone)]
struct Inventory {
    selected: credential::Info,
    providers: Vec<ProviderRecord>,
}

enum ClaudeDiscoveryFailure {
    Setup(&'static str),
    Probe(credential::Error),
    Catalog(&'static str),
}

impl ClaudeDiscoveryFailure {
    fn diagnostic(self) -> (&'static str, String) {
        match self {
            Self::Setup(reason) => ("adapter_setup", reason.into()),
            Self::Catalog(reason) => ("model_inventory", reason.into()),
            Self::Probe(error) => (
                match error {
                    credential::Error::ClaudeCliUnauthenticated
                    | credential::Error::ClaudeCliNonSubscription => "subscription_verification",
                    credential::Error::ClaudeAgent(_) => "adapter_discovery",
                    _ => "cli_preflight",
                },
                error.to_string(),
            ),
        }
    }

    fn retain_inventory(&self) -> bool {
        matches!(self, Self::Probe(error) if !matches!(error,
            credential::Error::ClaudeCliUnauthenticated
                | credential::Error::ClaudeCliNonSubscription
                | credential::Error::ClaudeCliProfileUnavailable
                | credential::Error::ClaudeCliMissing
        ))
    }
}

#[derive(Clone)]
pub struct AccountCatalog {
    pub preparation: auth::Preparation,
    pub claude: Option<auth::claude::Store>,
    pub environment: BTreeMap<String, String>,
    pub endpoints: BTreeMap<String, String>,
    http: reqwest::Client,
    accounts: Vec<Inventory>,
    source: Option<String>,
    next_reconcile: i64,
    configured: Option<(String, Catalog, Vec<DiscoveryDiagnostic>, i64)>,
    cursor_env: Option<(String, Vec<ycoding_schema::model::Info>)>,
    remote_baseline: Option<Catalog>,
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
            http: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(std::time::Duration::from_secs(3))
                .build()
                .map_err(|_| models_dev::Error::Request)?,
            accounts: Vec::new(),
            source: None,
            next_reconcile: 0,
            configured: None,
            cursor_env: None,
            remote_baseline: None,
        })
    }
    pub fn seed(
        &self,
        catalog: &mut Catalog,
        credentials: &credential::Service,
    ) -> Result<(), models_dev::Error> {
        let saved = credentials.all().map_err(|_| models_dev::Error::Storage)?;
        for id in catalog
            .providers
            .iter()
            .filter(|record| {
                matches!(
                    record.provider.id.0.as_str(),
                    Some("cursor" | "github-copilot")
                ) || record
                    .provider
                    .integration_id
                    .as_ref()
                    .is_some_and(|id| id.as_lossless().as_str() == Some(UPSTREAM_PROVIDER_ID))
            })
            .map(|record| record.provider.id.clone())
            .chain(
                self.accounts
                    .iter()
                    .flat_map(|account| account.providers.iter())
                    .filter(|record| {
                        matches!(
                            record.provider.id.0.as_str(),
                            Some("github-copilot" | "cursor")
                        ) || record.provider.integration_id.as_ref().is_some_and(|id| {
                            id.as_lossless().as_str() == Some(UPSTREAM_PROVIDER_ID)
                        })
                    })
                    .map(|record| record.provider.id.clone()),
            )
            .collect::<std::collections::BTreeSet<_>>()
        {
            catalog.account_clear(&id);
            if let Some(record) = catalog
                .providers
                .iter_mut()
                .find(|record| record.provider.id == id)
            {
                record.models.clear();
            }
        }
        let anthropic = provider::Id("anthropic".into());
        if catalog.provider_permitted(&anthropic) {
            for selected in &saved {
                if auth::claude::ensure_inference_profile(selected).is_err() {
                    catalog.account_update(selected, anthropic.clone(), Vec::new());
                }
            }
        }
        for inventory in &self.accounts {
            if !saved.iter().any(|current| {
                current.id() == inventory.selected.id()
                    && current.account_generation() == inventory.selected.account_generation()
            }) {
                continue;
            }
            for record in &inventory.providers {
                if auth::claude::ensure_inference_profile(&inventory.selected).is_err() {
                    catalog.account_update(
                        &inventory.selected,
                        record.provider.id.clone(),
                        record.models.clone(),
                    );
                } else {
                    publish(catalog, &inventory.selected, record.clone());
                }
            }
        }
        if !saved
            .iter()
            .any(|selected| selected.integration_id().as_str() == Some("cursor"))
            && let Some((key, models)) = &self.cursor_env
            && self.environment.get("CURSOR_API_KEY") == Some(key)
        {
            cursor::catalog::sync(catalog, models.clone());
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
        if let Some(record) = catalog
            .providers
            .iter_mut()
            .find(|record| record.provider.id.0 == UPSTREAM_PROVIDER_ID.into())
        {
            let connected = saved
                .iter()
                .any(|selected| selected.integration_id().as_str() == Some(UPSTREAM_PROVIDER_ID));
            if !connected
                && !self.environment.contains_key("OPENCODE_API_KEY")
                && record
                    .provider
                    .overlays
                    .settings
                    .as_ref()
                    .and_then(|settings| settings.0.get(&"apiKey".into()))
                    .and_then(text)
                    .is_none()
            {
                for model in &mut record.models {
                    model.enabled = false;
                }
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
                .collect(),
        ));
        if !force && self.source.as_ref() == Some(&source) && now < self.next_reconcile {
            self.seed(catalog, credentials)?;
            return Ok(Vec::new());
        }
        let baseline = catalog.clone();
        let mut next = Vec::new();
        let mut diagnostics = Vec::new();
        let mut claude_failed = false;
        if let Some(store) = &self.claude {
            store.retain_discovery_errors(&saved);
        }
        for selected in &saved {
            let integration = selected.integration_id().as_str().unwrap_or("");
            if !matches!(
                integration,
                "openai" | "github-copilot" | "cursor" | "anthropic"
            ) && integration != UPSTREAM_PROVIDER_ID
            {
                continue;
            }
            if !catalog.provider_permitted(&provider::Id(integration.into())) {
                continue;
            }
            if matches!(
                auth::claude::ensure_inference_profile(selected),
                Err(credential::Error::ClaudeCliUnavailable)
            ) {
                let store = self.claude.as_ref();
                let result = async {
                    let store = store.ok_or(ClaudeDiscoveryFailure::Setup(auth::claude::CLI_REQUIRED))?;
                    let sdk = store.resolve_sdk().map_err(ClaudeDiscoveryFailure::Setup)?;
                    let record = baseline
                        .providers
                        .iter()
                        .find(|record| record.provider.id.0.as_str() == Some(integration))
                        .ok_or(ClaudeDiscoveryFailure::Catalog(
                            "Anthropic catalog baseline is unavailable",
                        ))?;
                    let models = sdk
                        .discover(store.cli_source(), selected, &record.models)
                        .await
                        .map_err(ClaudeDiscoveryFailure::Probe)?;
                    if models.is_empty() {
                        return Err(ClaudeDiscoveryFailure::Catalog(
                            "Claude Code model discovery found no models with verified catalog metadata",
                        ));
                    }
                    Ok(ProviderRecord {
                        models,
                        ..record.clone()
                    })
                }
                .await;
                if credentials.current_account(selected).is_err() {
                    claude_failed = true;
                    continue;
                }
                match result {
                    Ok(record) => {
                        if let Some(store) = store {
                            store.update_discovery_error(selected, None);
                        }
                        next.push(Inventory {
                            selected: selected.clone(),
                            providers: vec![record],
                        });
                    }
                    Err(error) => {
                        claude_failed = true;
                        let retain = error.retain_inventory();
                        let (stage, reason) = error.diagnostic();
                        tracing::warn!(
                            provider = integration,
                            stage,
                            reason = %reason,
                            "Claude Code profile models unavailable"
                        );
                        if let Some(store) = store {
                            store.update_discovery_error(selected, Some(reason));
                        }
                        if retain
                            && let Some(previous) = self.accounts.iter().find(|account| {
                                account.selected.id() == selected.id()
                                    && account.selected.account_generation()
                                        == selected.account_generation()
                            })
                        {
                            next.push(Inventory {
                                selected: selected.clone(),
                                providers: previous.providers.clone(),
                            });
                        }
                    }
                }
                continue;
            }
            let prepared = self
                .preparation
                .prepare_value(credentials, selected.clone(), now, self.claude.as_ref())
                .await;
            let loaded = match prepared {
                Ok(prepared) => match prepared.domain() {
                    Ok(value) => self.discover(&baseline, selected, &value).await,
                    Err(_) => Err(models_dev::Error::Storage),
                },
                Err(_) => Err(models_dev::Error::Request),
            };
            match loaded {
                Ok(providers) if credentials.current_account(selected).is_ok() => {
                    next.push(Inventory {
                        selected: selected.clone(),
                        providers,
                    })
                }
                _ => {
                    diagnostics.push(DiscoveryDiagnostic {
                        provider_id: provider::Id(integration.into()),
                    });
                    if integration == "cursor" {
                        tracing::warn!(provider = "cursor", "failed to sync Cursor models");
                    }
                    if integration != "github-copilot"
                        && let Some(previous) = self.accounts.iter().find(|account| {
                            account.selected.id() == selected.id()
                                && account.selected.account_generation()
                                    == selected.account_generation()
                        })
                    {
                        next.push(Inventory {
                            selected: selected.clone(),
                            providers: previous.providers.clone(),
                        });
                    }
                    if integration == "github-copilot"
                        && let Some(mut record) = baseline
                            .providers
                            .iter()
                            .find(|record| record.provider.id.0 == "github-copilot".into())
                            .cloned()
                    {
                        record.models.clear();
                        next.push(Inventory {
                            selected: selected.clone(),
                            providers: vec![record],
                        });
                    }
                }
            }
        }
        for id in self
            .accounts
            .iter()
            .flat_map(|account| account.providers.iter())
            .filter(|record| {
                record
                    .provider
                    .integration_id
                    .as_ref()
                    .is_some_and(|id| id.as_lossless().as_str() == Some(UPSTREAM_PROVIDER_ID))
                    || matches!(
                        record.provider.id.0.as_str(),
                        Some("github-copilot" | "cursor")
                    )
            })
            .map(|record| record.provider.id.clone())
            .collect::<std::collections::BTreeSet<_>>()
        {
            catalog.account_clear(&id);
            if let Some(record) = catalog
                .providers
                .iter_mut()
                .find(|record| record.provider.id == id)
            {
                record.models.clear();
            }
        }
        self.accounts = next;
        self.source = (!claude_failed
            && !diagnostics
                .iter()
                .any(|diagnostic| diagnostic.provider_id.0 == "cursor".into()))
        .then_some(source);
        self.next_reconcile = now.saturating_add(60_000);
        self.seed(catalog, credentials)?;
        if let Some(context) = &self.preparation.providers {
            let cursor_identities = saved
                .iter()
                .filter(|selected| selected.integration_id().as_str() == Some("cursor"))
                .map(|selected| {
                    crate::resources::model::account_identity(selected)
                        .to_utf8()
                        .map_err(|_| models_dev::Error::InvalidSource)
                })
                .collect::<Result<Vec<_>, _>>()?;
            context.cursor.retain_accounts(&cursor_identities).await;
        }
        if catalog.provider_permitted(&provider::Id("cursor".into()))
            && !saved
                .iter()
                .any(|selected| selected.integration_id().as_str() == Some("cursor"))
            && let Some(key) = self.environment.get("CURSOR_API_KEY")
        {
            let discovered = async {
                let bearer = self
                    .preparation
                    .cursor
                    .as_ref()
                    .ok_or(models_dev::Error::Request)?
                    .resolve(None, Some(key), now)
                    .await
                    .map_err(|_| models_dev::Error::Request)?;
                let response = self.cursor_models(&bearer).await?;
                Ok::<_, models_dev::Error>(cursor::models::from_cursor(
                    &ycoding_ai::cursor::models::available_models(&response)
                        .map_err(|_| models_dev::Error::InvalidSource)?,
                ))
            }
            .await;
            let models = match discovered {
                Ok(models) => models,
                Err(_) => {
                    tracing::warn!(provider = "cursor", "failed to sync Cursor models");
                    diagnostics.push(DiscoveryDiagnostic {
                        provider_id: provider::Id("cursor".into()),
                    });
                    self.source = None;
                    self.cursor_env
                        .as_ref()
                        .map(|(_, models)| models.clone())
                        .unwrap_or_default()
                }
            };
            self.cursor_env = Some((key.clone(), models.clone()));
            cursor::catalog::sync(catalog, models);
        }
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
        self.remote_baseline = Some(Catalog::new(snapshots.clone()));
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
    ) -> Result<Vec<ProviderRecord>, models_dev::Error> {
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
        if integration == UPSTREAM_PROVIDER_ID {
            let server = metadata
                .and_then(|metadata| metadata.get(&"server".into()))
                .and_then(text)
                .unwrap_or("https://console.opencode.ai");
            let server = self
                .endpoints
                .get(UPSTREAM_PROVIDER_ID)
                .map(String::as_str)
                .unwrap_or(server);
            let mut request = self
                .http
                .get(format!("{}/api/config", server.trim_end_matches('/')))
                .bearer_auth(token);
            if let Some(org) = metadata
                .and_then(|metadata| metadata.get(&"orgID".into()))
                .and_then(text)
            {
                request = request.header("x-org-id", org);
            }
            let response = request
                .send()
                .await
                .map_err(|_| models_dev::Error::Request)?;
            if response.status().as_u16() == 404 {
                return Ok(self
                    .accounts
                    .iter()
                    .find(|account| {
                        account.selected.id() == selected.id()
                            && account.selected.account_generation()
                                == selected.account_generation()
                    })
                    .map(|account| account.providers.clone())
                    .unwrap_or_default());
            }
            let response = json(response).await?;
            let providers = field(&response, "config")
                .and_then(|config| field(config, "providers"))
                .ok_or(models_dev::Error::InvalidSource)?;
            let providers = sanitize(providers);
            let mut remote = self.remote_baseline.as_ref().unwrap_or(baseline).clone();
            remote.configure(&[object(&[("providers", providers.clone())])])?;
            let JsonValue::Object(providers) = providers else {
                return Err(models_dev::Error::InvalidSource);
            };
            return Ok(providers
                .iter()
                .filter_map(|(id, _)| {
                    remote
                        .providers
                        .iter()
                        .find(|record| &record.provider.id.0 == id)
                })
                .cloned()
                .map(|mut record| {
                    record.provider.integration_id = Some(
                        ycoding_schema::integration::Id::new(UPSTREAM_PROVIDER_ID)
                            .expect("static integration"),
                    );
                    record
                })
                .collect());
        }
        if integration == "cursor" {
            let response = self.cursor_models(token).await?;
            let available = ycoding_ai::cursor::models::available_models(&response)
                .map_err(|_| models_dev::Error::InvalidSource)?;
            if let Some(context) = &self.preparation.providers {
                context
                    .cursor
                    .set_models(selected, available.clone())
                    .await
                    .map_err(|_| models_dev::Error::InvalidSource)?;
            }
            let models = cursor::models::from_cursor(&available);
            let mut catalog = Catalog::default();
            cursor::catalog::sync(&mut catalog, models);
            return Ok(catalog.providers);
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
            return Ok(vec![record]);
        }
        if integration == "github-copilot" {
            let token = match value {
                ycoding_schema::credential::Value::OAuth(value) => value
                    .refresh
                    .as_str()
                    .ok_or(models_dev::Error::InvalidSource)?,
                _ => token,
            };
            let enterprise = metadata
                .and_then(|metadata| metadata.get(&"enterpriseUrl".into()))
                .and_then(text);
            let base = self
                .endpoints
                .get("github-copilot")
                .cloned()
                .unwrap_or_else(|| {
                    enterprise
                        .map(|domain| {
                            format!(
                                "https://copilot-api.{}",
                                domain.trim_start_matches("https://").trim_end_matches('/')
                            )
                        })
                        .unwrap_or_else(|| "https://api.githubcopilot.com".into())
                });
            let response = json(
                self.http
                    .get(format!("{base}/models"))
                    .bearer_auth(token)
                    .header("X-GitHub-Api-Version", "2026-06-01")
                    .header("Copilot-Integration-Id", "vscode-chat")
                    .send()
                    .await
                    .map_err(|_| models_dev::Error::Request)?,
            )
            .await?;
            record.models = copilot_models(&response, &base, &record)?;
            return Ok(vec![record]);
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
            url.query_pairs_mut()
                .append_pair("client_version", "0.157.1");
            let response = async {
                json(
                    self.http
                        .get(url)
                        .bearer_auth(token)
                        .header("chatgpt-account-id", account)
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
                        .send()
                        .await
                        .map_err(|_| models_dev::Error::Request)?,
                )
                .await
            }
            .await
            .ok();
            for model in &mut record.models {
                model.daybreak = None;
            }
            if let Some(JsonValue::Array(models)) = response
                .as_ref()
                .and_then(|response| field(response, "models"))
            {
                for model in &mut record.models {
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
        Ok(vec![record])
    }
    async fn cursor_models(&self, token: &str) -> Result<JsonValue, models_dev::Error> {
        let base = self
            .endpoints
            .get("cursor")
            .map(String::as_str)
            .unwrap_or("https://api2.cursor.sh");
        json(self.http.post(format!("{base}/aiserver.v1.AiService/AvailableModels")).bearer_auth(token).header("connect-protocol-version","1").header("content-type","application/json").body("{\"includeLongContextModels\":true,\"useModelParameters\":true,\"useCloudAgentEffortModes\":true}").send().await.map_err(|_|models_dev::Error::Request)?).await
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
fn publish(catalog: &mut Catalog, selected: &credential::Info, record: ProviderRecord) {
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
async fn json(response: reqwest::Response) -> Result<JsonValue, models_dev::Error> {
    if !response.status().is_success() {
        return Err(models_dev::Error::Request);
    }
    if response
        .content_length()
        .is_some_and(|length| length > 4 * 1024 * 1024)
    {
        return Err(models_dev::Error::InvalidSource);
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|_| models_dev::Error::Request)?;
    if bytes.len() > 4 * 1024 * 1024 {
        return Err(models_dev::Error::InvalidSource);
    }
    ycoding_schema::parse_json(
        std::str::from_utf8(&bytes).map_err(|_| models_dev::Error::InvalidSource)?,
    )
    .map_err(|_| models_dev::Error::InvalidSource)
}
fn sanitize(value: &JsonValue) -> JsonValue {
    match value {
        JsonValue::Object(fields) => {
            let mut result = ycoding_schema::JsonObject::new();
            for (name, value) in fields.iter() {
                let value = if name.as_str() == Some("settings") {
                    if let JsonValue::Object(settings) = value {
                        let mut result = ycoding_schema::JsonObject::new();
                        for (name, value) in settings.iter().filter(|(name, _)| {
                            !matches!(name.as_str(), Some("apiKey" | "headers"))
                        }) {
                            result.insert(name.clone(), value.clone());
                        }
                        JsonValue::Object(result)
                    } else {
                        value.clone()
                    }
                } else {
                    sanitize(value)
                };
                result.insert(name.clone(), value);
            }
            JsonValue::Object(result)
        }
        JsonValue::Array(values) => JsonValue::Array(values.iter().map(sanitize).collect()),
        _ => value.clone(),
    }
}
fn copilot_models(
    response: &JsonValue,
    base: &str,
    record: &ProviderRecord,
) -> Result<Vec<ycoding_schema::model::Info>, models_dev::Error> {
    let Some(JsonValue::Array(rows)) = field(response, "data") else {
        return Err(models_dev::Error::InvalidSource);
    };
    let mut models = Vec::new();
    for row in rows {
        let Some(id) = field(row, "id").and_then(text) else {
            continue;
        };
        let Some(capabilities) = field(row, "capabilities") else {
            continue;
        };
        let Some(limits) = field(capabilities, "limits") else {
            continue;
        };
        let Some(supports) = field(capabilities, "supports") else {
            continue;
        };
        if !matches!(field(row, "model_picker_enabled"), Some(JsonValue::Bool(_)))
            || field(row, "name").and_then(text).is_none()
            || field(row, "version").and_then(text).is_none()
            || field(capabilities, "family").and_then(text).is_none()
        {
            continue;
        }
        let Some(input) = field(limits, "max_prompt_tokens") else {
            continue;
        };
        let Some(output) = field(limits, "max_output_tokens") else {
            continue;
        };
        let Some(JsonValue::Bool(tools)) = field(supports, "tool_calls") else {
            continue;
        };
        if field(row, "policy")
            .and_then(|policy| field(policy, "state"))
            .and_then(text)
            == Some("disabled")
        {
            continue;
        }
        let endpoints = field(row, "supported_endpoints").and_then(|value| {
            if let JsonValue::Array(values) = value {
                Some(values)
            } else {
                None
            }
        });
        let has = |name: &str| {
            endpoints.is_some_and(|values| values.iter().any(|value| text(value) == Some(name)))
        };
        let endpoint = if has("/v1/messages") {
            "messages"
        } else if has("/responses") {
            "responses"
        } else {
            "chat"
        };
        let previous = record
            .models
            .iter()
            .filter(|model| model.model_id.as_str() == Some(id))
            .cloned()
            .collect::<Vec<_>>();
        let new = previous.is_empty();
        let mut aliases = if new {
            vec![empty_model(record.provider.id.clone(), id.into())?]
        } else {
            previous
        };
        for model in &mut aliases {
            model.model_id = id.into();
            if new {
                model.name = field(row, "name").and_then(text).unwrap_or(id).into();
            }
            model.family = model
                .family
                .clone()
                .or_else(|| field(capabilities, "family").and_then(text).map(Into::into));
            model.package = Some(
                format!(
                    "aisdk:{}",
                    if endpoint == "messages" {
                        "@ai-sdk/anthropic"
                    } else {
                        "@ai-sdk/github-copilot"
                    }
                )
                .into(),
            );
            if model.time.released.get() == 0.0
                && let Some(version) = field(row, "version").and_then(text)
            {
                let date = version.strip_prefix(&format!("{id}-")).unwrap_or(version);
                model.time.released = ycoding_schema::schema::Finite::new(
                    models_dev::date_millis(date).unwrap_or(0.0),
                )?;
            }
            let mut settings = object(&[
                (
                    "baseURL",
                    format!("{base}{}", if endpoint == "messages" { "/v1" } else { "" }).encode(),
                ),
                ("endpoint", endpoint.encode()),
            ]);
            if endpoint == "messages" {
                set(&mut settings, "toolStreaming", false.encode());
            }
            if endpoint == "responses" {
                set(&mut settings, "store", false.encode());
                if field(supports, "reasoning_effort").is_some_and(
                    |value| matches!(value,JsonValue::Array(values) if !values.is_empty()),
                ) {
                    set(
                        &mut settings,
                        "include",
                        JsonValue::Array(vec!["reasoning.encrypted_content".encode()]),
                    );
                }
                if !matches!(
                    field(capabilities, "family").and_then(text),
                    Some("gpt-5" | "gpt-5.1" | "gpt-5.2")
                ) {
                    let threshold = if let JsonValue::Number(input) = input {
                        if *input > 0.0 {
                            (input * 0.9).floor()
                        } else {
                            50000.0
                        }
                    } else {
                        50000.0
                    };
                    set(
                        &mut settings,
                        "contextManagement",
                        JsonValue::Array(vec![object(&[
                            ("type", "compaction".encode()),
                            ("compactThreshold", threshold.encode()),
                        ])]),
                    );
                }
            }
            model.settings = Some(provider::Settings::decode(&merge_json(
                &model
                    .settings
                    .as_ref()
                    .map(DomainEncode::encode)
                    .unwrap_or_else(|| object(&[])),
                &settings,
            ))?);
            model.capabilities.tools = *tools;
            model.capabilities.input = vec!["text".into()];
            if field(supports, "vision") == Some(&JsonValue::Bool(true)) {
                model.capabilities.input.push("image".into());
            }
            model.capabilities.output = vec!["text".into()];
            model.limit = ycoding_schema::model::Limit::decode(&object(&[
                (
                    "context",
                    field(limits, "max_context_window_tokens")
                        .unwrap_or(input)
                        .clone(),
                ),
                ("input", input.clone()),
                ("output", output.clone()),
            ]))?;
            model.enabled = field(row, "model_picker_enabled") == Some(&JsonValue::Bool(true))
                && id != "gpt-5-chat-latest";
            model.variants.clear();
            if let Some(JsonValue::Array(efforts)) = field(supports, "reasoning_effort")
                && (endpoint != "messages"
                    || field(supports, "adaptive_thinking") == Some(&JsonValue::Bool(true)))
            {
                model.variants = efforts
                    .iter()
                    .filter_map(|effort| text(effort))
                    .map(|effort| {
                        let options = if endpoint == "messages" {
                            let mut thinking = object(&[("type", "adaptive".encode())]);
                            if id.contains("opus-4.7") {
                                set(&mut thinking, "display", "summarized".encode());
                            }
                            object(&[("effort", effort.encode()), ("thinking", thinking)])
                        } else {
                            object(&[
                                ("reasoningEffort", effort.encode()),
                                ("reasoningSummary", "auto".encode()),
                                (
                                    "include",
                                    JsonValue::Array(vec!["reasoning.encrypted_content".encode()]),
                                ),
                            ])
                        };
                        ycoding_schema::model::Variant::decode(&object(&[
                            ("id", effort.encode()),
                            ("settings", options),
                        ]))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
            }
            if model.variants.is_empty()
                && let Some(JsonValue::Number(max)) = field(supports, "max_thinking_budget")
            {
                model.variants = [("max", max - 1.0), ("high", (max / 2.0).floor())]
                    .into_iter()
                    .map(|(id, budget)| {
                        ycoding_schema::model::Variant::decode(&object(&[
                            ("id", id.encode()),
                            (
                                "settings",
                                object(&[(
                                    "thinking",
                                    object(&[
                                        ("type", "enabled".encode()),
                                        ("budgetTokens", budget.encode()),
                                    ]),
                                )]),
                            ),
                        ]))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
            }
            let prices = field(row, "billing").and_then(|billing| field(billing, "token_prices"));
            let multiplier = prices
                .and_then(|prices| field(prices, "batch_size"))
                .and_then(|value| {
                    if let JsonValue::Number(value) = value {
                        (*value > 0.0).then_some(10000.0 / value)
                    } else {
                        None
                    }
                })
                .unwrap_or(0.0);
            let price = |name| {
                prices
                    .and_then(|prices| field(prices, "default"))
                    .and_then(|prices| field(prices, name))
                    .and_then(|value| {
                        if let JsonValue::Number(value) = value {
                            Some(*value * multiplier)
                        } else {
                            None
                        }
                    })
                    .unwrap_or(0.0)
            };
            let mut encoded = model.encode();
            set(
                &mut encoded,
                "cost",
                JsonValue::Array(vec![object(&[
                    ("input", price("input_price").encode()),
                    ("output", price("output_price").encode()),
                    (
                        "cache",
                        object(&[
                            ("read", price("cache_price").encode()),
                            ("write", 0.0.encode()),
                        ]),
                    ),
                ])]),
            );
            *model = ycoding_schema::model::Info::decode(&encoded)?;
        }
        models.extend(aliases);
    }
    Ok(models)
}
