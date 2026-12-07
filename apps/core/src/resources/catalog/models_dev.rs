use super::{field, object, set};
use ring::rand::SecureRandom;
use std::sync::Arc;
use std::{
    fmt,
    path::PathBuf,
    time::{Duration, SystemTime},
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonPath, JsonValue, LosslessString, ObjectDecoder, model, provider,
};
static ROOT: JsonPath = JsonPath(Vec::new());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidSource,
    Storage,
    Request,
    Closed,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidSource => "Invalid models.dev catalog",
            Self::Storage => "Model catalog cache operation failed",
            Self::Request => "Model catalog refresh failed",
            Self::Closed => "Model catalog worker closed",
        })
    }
}
impl std::error::Error for Error {}
impl From<ycoding_schema::DecodeError> for Error {
    fn from(_: ycoding_schema::DecodeError) -> Self {
        Self::InvalidSource
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub info: provider::Info,
    pub models: Vec<model::Info>,
    pub environment: Vec<LosslessString>,
    pub unsupported_temperature: std::collections::BTreeSet<LosslessString>,
}

pub fn normalize(source: &JsonValue) -> Result<Vec<Snapshot>, Error> {
    let JsonValue::Object(providers) = source else {
        return Err(Error::InvalidSource);
    };
    let mut snapshots = Vec::new();
    for (_, provider) in providers.iter() {
        snapshots.push(normalize_provider(provider)?);
    }
    if let Some(snapshot) = snapshots
        .iter_mut()
        .find(|p| p.info.id.0 == "openai".into())
        && !snapshot
            .models
            .iter()
            .any(|m| m.id == "gpt-daybreak-blue-latest".into())
        && let Some(mut alias) = snapshot
            .models
            .iter()
            .find(|m| m.id == "gpt-5.6-sol".into())
            .cloned()
    {
        if snapshot.unsupported_temperature.contains(&alias.id) {
            snapshot
                .unsupported_temperature
                .insert("gpt-daybreak-blue-latest".into());
        }
        alias.id = "gpt-daybreak-blue-latest".into();
        alias.model_id = alias.id.clone();
        alias.name = "Daybreak Blue".into();
        snapshot.models.push(alias);
    }
    Ok(snapshots)
}
fn normalize_provider(value: &JsonValue) -> Result<Snapshot, Error> {
    let o = ObjectDecoder::new(value, &ROOT)?;
    let id: provider::Id = o.field("id")?;
    let name: LosslessString = o.field("name")?;
    let environment: Vec<LosslessString> = o.field("env")?;
    let npm: Option<LosslessString> = o.optional("npm")?;
    let api: Option<LosslessString> = o.optional("api")?;
    let package = npm
        .as_ref()
        .filter(|s| !s.is_empty())
        .map(|s| concat(&"aisdk:".into(), &[], s).encode())
        .unwrap_or_else(|| "".encode());
    let mut info = object(&[
        ("id", id.encode()),
        ("name", name.encode()),
        ("package", package),
    ]);
    if let Some(api) = api {
        set(&mut info, "settings", object(&[("baseURL", api.encode())]));
    }
    let models: ycoding_schema::JsonObject = o.field("models")?;
    let mut normalized = Vec::new();
    let mut unsupported_temperature = std::collections::BTreeSet::new();
    for (_, source) in models.iter() {
        validate_model(source)?;
        let id_value: LosslessString = ObjectDecoder::new(source, &ROOT)?.field("id")?;
        let supports_temperature = field(source, "temperature") != Some(&JsonValue::Bool(false));
        if !supports_temperature {
            unsupported_temperature.insert(id_value.clone());
        }
        let npm = field(source, "provider")
            .and_then(|p| field(p, "npm"))
            .and_then(text)
            .or_else(|| npm.as_ref().and_then(LosslessString::as_str));
        let variants = super::variants::variants(npm, source)?;
        let base = model_info(id.clone(), id_value.clone(), source, npm, &variants, None)?;
        if let Some(JsonValue::Object(modes)) =
            field(source, "experimental").and_then(|v| field(v, "modes"))
        {
            for (mode, options) in modes.iter() {
                if !supports_temperature {
                    unsupported_temperature.insert(concat(&id_value, &[45], mode));
                }
                let mut model = model_info(
                    id.clone(),
                    concat(&id_value, &[45], mode),
                    source,
                    npm,
                    &variants,
                    field(options, "provider"),
                )?;
                model.name = concat(&base.name, &[32], &capitalize(mode));
                if let Some(override_cost) = field(options, "cost") {
                    let mut costs = base.cost.clone();
                    for cost in costs_for(override_cost)? {
                        if let Some(current) = costs.iter_mut().find(|c| c.tier == cost.tier) {
                            *current = cost;
                        } else {
                            costs.push(cost);
                        }
                    }
                    model.cost = costs;
                }
                normalized.push(model);
            }
        }
        normalized.push(base);
        let index = normalized.len() - 1;
        let count = field(source, "experimental")
            .and_then(|v| field(v, "modes"))
            .and_then(|v| match v {
                JsonValue::Object(v) => Some(v.len()),
                _ => None,
            })
            .unwrap_or(0);
        if count > 0 {
            let base = normalized.remove(index);
            normalized.insert(index - count, base);
        }
    }
    Ok(Snapshot {
        info: provider::Info::decode(&info)?,
        models: normalized,
        environment,
        unsupported_temperature,
    })
}
fn validate_model(value: &JsonValue) -> Result<(), Error> {
    let o = ObjectDecoder::new(value, &ROOT)?;
    o.field::<LosslessString>("id")?;
    o.field::<LosslessString>("name")?;
    o.field::<LosslessString>("release_date")?;
    o.field::<bool>("attachment")?;
    o.field::<bool>("reasoning")?;
    o.field::<bool>("tool_call")?;
    o.optional::<bool>("temperature")?;
    o.optional::<LosslessString>("family")?;
    if let Some(value) = field(value, "status")
        && !["alpha", "beta", "deprecated"]
            .iter()
            .any(|s| text(value) == Some(s))
    {
        return Err(Error::InvalidSource);
    }
    let limit: JsonValue = o.field("limit")?;
    let limit = ObjectDecoder::new(&limit, &ROOT)?;
    limit.field::<f64>("context")?;
    limit.field::<f64>("output")?;
    limit.optional::<f64>("input")?;
    if let Some(modalities) = field(value, "modalities") {
        let modalities = ObjectDecoder::new(modalities, &ROOT)?;
        for key in ["input", "output"] {
            for modality in modalities.field::<Vec<LosslessString>>(key)? {
                if !["text", "audio", "image", "video", "pdf"]
                    .iter()
                    .any(|s| modality == (*s).into())
                {
                    return Err(Error::InvalidSource);
                }
            }
        }
    }
    if let Some(JsonValue::Array(options)) = field(value, "reasoning_options") {
        for option in options {
            let o = ObjectDecoder::new(option, &ROOT)?;
            match o.field::<LosslessString>("type")?.as_str() {
                Some("toggle") => {}
                Some("effort") => {
                    let values: Vec<JsonValue> = o.field("values")?;
                    if values
                        .iter()
                        .any(|v| !matches!(v, JsonValue::String(_) | JsonValue::Null))
                    {
                        return Err(Error::InvalidSource);
                    }
                }
                Some("budget_tokens") => {
                    o.optional::<f64>("min")?;
                    o.optional::<f64>("max")?;
                }
                _ => return Err(Error::InvalidSource),
            }
        }
    } else if field(value, "reasoning_options").is_some() {
        return Err(Error::InvalidSource);
    }
    Ok(())
}
fn model_info(
    provider: provider::Id,
    id: LosslessString,
    source: &JsonValue,
    npm: Option<&str>,
    variants: &[model::Variant],
    request: Option<&JsonValue>,
) -> Result<model::Info, Error> {
    let o = ObjectDecoder::new(source, &ROOT)?;
    let source_id: LosslessString = o.field("id")?;
    let mut model = super::empty_model(provider, id)?;
    model.model_id = source_id;
    model.name = o.field("name")?;
    model.family = o
        .optional::<LosslessString>("family")?
        .filter(|s| !s.is_empty());
    model.limit = model::Limit::decode(field(source, "limit").ok_or(Error::InvalidSource)?)?;
    model.status = o.optional("status")?.unwrap_or_else(|| "active".into());
    model.time.released = ycoding_schema::schema::Finite::new(
        o.field::<LosslessString>("release_date")?
            .as_str()
            .and_then(date_millis)
            .unwrap_or(0.0),
    )?;
    model.cost = costs(field(source, "cost"))?;
    model.variants = variants.to_vec();
    model.capabilities.tools = o.field("tool_call")?;
    if let Some(modalities) = field(source, "modalities") {
        let o = ObjectDecoder::new(modalities, &ROOT)?;
        model.capabilities.input = o.field("input")?;
        model.capabilities.output = o.field("output")?;
    }
    if let Some(provider) = field(source, "provider") {
        let o = ObjectDecoder::new(provider, &ROOT)?;
        if let Some(npm) = o
            .optional::<LosslessString>("npm")?
            .filter(|s| !s.is_empty())
        {
            model.package = Some(concat(&"aisdk:".into(), &[], &npm));
        }
        if let Some(api) = o.optional::<LosslessString>("api")?
            && !api.is_empty()
        {
            model.settings = Some(provider::Settings::decode(&object(&[(
                "baseURL",
                api.encode(),
            )]))?);
        }
    }
    if npm == Some("@ai-sdk/openai") && o.field::<bool>("reasoning")? {
        model.settings = super::merge_settings(
            model.settings.as_ref(),
            Some(&provider::Settings::decode(&object(&[(
                "include",
                JsonValue::Array(vec!["reasoning.encrypted_content".encode()]),
            )]))?),
        );
    }
    if let Some(request) = request {
        let o = ObjectDecoder::new(request, &ROOT)?;
        model.headers = o.optional("headers")?;
        model.body = o.optional("body")?;
    }
    Ok(model)
}
fn costs(source: Option<&JsonValue>) -> Result<Vec<model::Cost>, Error> {
    match source {
        Some(source) => costs_for(source),
        None => Ok(vec![]),
    }
}
fn costs_for(source: &JsonValue) -> Result<Vec<model::Cost>, Error> {
    let mut result = vec![one_cost(source, None)?];
    let o = ObjectDecoder::new(source, &ROOT)?;
    let tiers: Option<Vec<JsonValue>> = o.optional("tiers")?;
    for tier in tiers.as_deref().unwrap_or(&[]) {
        result.push(one_cost(tier, field(tier, "tier"))?);
    }
    if tiers.as_ref().is_none_or(Vec::is_empty)
        && let Some(cost) = field(source, "context_over_200k")
    {
        result.push(one_cost(
            cost,
            Some(&object(&[
                ("type", "context".encode()),
                ("size", 200000.0.encode()),
            ])),
        )?);
    }
    Ok(result)
}
fn one_cost(source: &JsonValue, tier: Option<&JsonValue>) -> Result<model::Cost, Error> {
    let o = ObjectDecoder::new(source, &ROOT)?;
    Ok(model::Cost {
        tier: tier.map(model::Tier::decode).transpose()?,
        input: o.field("input")?,
        output: o.field("output")?,
        cache: model::CacheCost {
            read: o
                .optional("cache_read")?
                .unwrap_or_else(ycoding_schema::money::UsdPerMillionTokens::zero),
            write: o
                .optional("cache_write")?
                .unwrap_or_else(ycoding_schema::money::UsdPerMillionTokens::zero),
        },
    })
}
pub(crate) fn text(v: &JsonValue) -> Option<&str> {
    match v {
        JsonValue::String(s) => s.as_str(),
        _ => None,
    }
}
fn concat(a: &LosslessString, separator: &[u16], b: &LosslessString) -> LosslessString {
    LosslessString::from_utf16(
        a.code_units()
            .chain(separator.iter().copied())
            .chain(b.code_units())
            .collect(),
    )
}
fn capitalize(value: &LosslessString) -> LosslessString {
    let mut units = value.code_units();
    let Some(first) = units.next() else {
        return value.clone();
    };
    let prefix = char::from_u32(first as u32)
        .map(|c| c.to_uppercase().collect::<String>())
        .map(|s| s.encode_utf16().collect::<Vec<_>>())
        .unwrap_or(vec![first]);
    LosslessString::from_utf16(prefix.into_iter().chain(units).collect())
}

pub(crate) fn date_millis(date: &str) -> Option<f64> {
    super::date::parse(date)
}

#[derive(Clone)]
pub struct Options {
    pub source: String,
    pub cache: PathBuf,
    pub file: Option<PathBuf>,
    pub bundled: Option<JsonValue>,
    pub fetch: bool,
    pub user_agent: String,
}
pub struct Service {
    pub event_source: crate::event_feed::EventSource,
    options: Options,
    bundled_raw: Option<&'static str>,
    client: crate::exec::HttpClient,
    snapshot: maitake_sync::Mutex<Option<Vec<Snapshot>>>,
    load: maitake_sync::Mutex<()>,
    refreshed: see::sync::Sender<u64>,
    cleanup_error: see::sync::Sender<Option<Error>>,
}
impl Service {
    pub fn new(options: Options) -> Result<Self, Error> {
        Ok(Self {
            options,
            bundled_raw: None,
            event_source: Default::default(),
            client: crate::exec::HttpClient::new(|| {
                crate::exec::http_client_builder()
                    .use_rustls_default()
                    .no_proxy()
                    .redirect(cyper::redirect::Policy::none())
                    .build()
            }),
            snapshot: maitake_sync::Mutex::new(None),
            load: maitake_sync::Mutex::new(()),
            refreshed: see::sync::channel(0).0,
            cleanup_error: see::sync::channel(None).0,
        })
    }
    pub fn with_bundled_raw(mut self, raw: &'static str) -> Self {
        self.bundled_raw = Some(raw);
        self
    }
    pub async fn get(&self) -> Result<Vec<Snapshot>, Error> {
        let _load = self.load.lock().await;
        if let Some(snapshot) = self.snapshot.lock().await.as_ref() {
            return Ok(snapshot.clone());
        }
        let path = self.options.file.as_ref().unwrap_or(&self.options.cache);
        let disk = match crate::exec::fs::read_to_string(path).await {
            Ok(text) => crate::exec::spawn_blocking(move || {
                ycoding_schema::parse_json(&text)
                    .ok()
                    .and_then(|v| normalize(&v).ok())
            })
            .await
            .map_err(|_| Error::Closed)?,
            Err(_) => None,
        };
        if disk.is_none() && self.options.file.is_none() {
            let error = match crate::exec::fs::remove_file(path).await {
                Ok(()) => None,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(_) => Some(Error::Storage),
            };
            let _ = self.cleanup_error.send_replace(error);
        }
        let loaded = if let Some(disk) = disk {
            disk
        } else if let Some(bundled) = self.options.bundled.clone() {
            crate::exec::spawn_blocking(move || normalize(&bundled))
                .await
                .map_err(|_| Error::Closed)??
        } else if let Some(raw) = self.bundled_raw {
            crate::exec::spawn_blocking(move || {
                normalize(&ycoding_schema::parse_json(raw).map_err(|_| Error::InvalidSource)?)
            })
            .await
            .map_err(|_| Error::Closed)??
        } else if !self.options.fetch {
            vec![]
        } else {
            let _lock = self.cache_lock().await?;
            self.fetch_and_write().await?
        };
        *self.snapshot.lock().await = Some(loaded.clone());
        Ok(loaded)
    }
    pub fn read_only(&self) -> Result<Vec<Snapshot>, Error> {
        let path = self.options.file.as_ref().unwrap_or(&self.options.cache);
        match std::fs::read_to_string(path) {
            Ok(text) => {
                normalize(&ycoding_schema::parse_json(&text).map_err(|_| Error::InvalidSource)?)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if let Some(bundled) = self.options.bundled.as_ref() {
                    normalize(bundled)
                } else if let Some(raw) = self.bundled_raw {
                    normalize(&ycoding_schema::parse_json(raw).map_err(|_| Error::InvalidSource)?)
                } else {
                    Ok(Vec::new())
                }
            }
            Err(_) => Err(Error::Storage),
        }
    }
    pub async fn refresh(&self, force: bool) -> Result<bool, Error> {
        if !force && self.fresh().await {
            return Ok(false);
        }
        let _lock = self.cache_lock().await?;
        if !force && self.fresh().await {
            return Ok(false);
        }
        self.fetch_and_write().await?;
        drop(_lock);
        let _load = self.load.lock().await;
        *self.snapshot.lock().await = None;
        self.refreshed
            .send_modify(|generation| *generation = generation.saturating_add(1));
        self.event_source
            .emit(crate::event_feed::Data::ModelsDevRefreshed(Box::new(
                ycoding_schema::models_dev::Empty,
            )))
            .map_err(|_| Error::Closed)?;
        Ok(true)
    }
    pub fn refreshed(&self) -> see::sync::Receiver<u64> {
        self.refreshed.subscribe()
    }
    pub fn cleanup_error(&self) -> Option<Error> {
        *self.cleanup_error.borrow()
    }
    pub fn start(self: &Arc<Self>) -> Option<RefreshWorker> {
        if !self.options.fetch {
            return None;
        }
        let service = self.clone();
        let (sender, error) = see::sync::channel(None);
        let handle = crate::exec::spawn(async move {
            loop {
                let result = service.refresh(false).await;
                let _ = sender.send_replace(result.err());
                crate::exec::sleep(Duration::from_secs(3600)).await;
            }
        });
        Some(RefreshWorker {
            handle: Some(handle),
            error,
        })
    }
    async fn fresh(&self) -> bool {
        crate::exec::fs::metadata(&self.options.cache)
            .await
            .ok()
            .and_then(|m| m.modified().ok())
            .map(|m| {
                SystemTime::now()
                    .duration_since(m)
                    .unwrap_or(Duration::ZERO)
            })
            .is_some_and(|age| age < Duration::from_secs(300))
    }
    async fn cache_lock(&self) -> Result<std::fs::File, Error> {
        let path = self.options.cache.with_extension("lock");
        let file = crate::exec::spawn_blocking(move || {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|_| Error::Storage)?;
            }
            let file = std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(path)
                .map_err(|_| Error::Storage)?;
            Ok::<_, Error>(file)
        })
        .await
        .map_err(|_| Error::Closed)??;
        let started = std::time::Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(std::fs::TryLockError::WouldBlock) => {}
                Err(_) => return Err(Error::Storage),
            }
            if started.elapsed() >= Duration::from_secs(300) {
                return Err(Error::Storage);
            }
            crate::exec::sleep(Duration::from_millis(100)).await;
        }
    }
    async fn fetch_and_write(&self) -> Result<Vec<Snapshot>, Error> {
        let text = crate::exec::timeout(Duration::from_secs(10), self.fetch_text())
            .await
            .map_err(|_| Error::Request)??;
        let cache = self.options.cache.clone();
        crate::exec::spawn_blocking(move || {
            use crate::resources::staging;
            use std::io::Write;
            let snapshots =
                normalize(&ycoding_schema::parse_json(&text).map_err(|_| Error::InvalidSource)?)?;
            let parent = cache.parent().ok_or(Error::Storage)?;
            std::fs::create_dir_all(parent).map_err(|_| Error::Storage)?;
            let mut stage =
                staging::Stage::create(parent, staging::CATALOG).map_err(|_| Error::Storage)?;
            let result = stage
                .file
                .write_all(text.as_bytes())
                .and_then(|()| std::fs::rename(&stage.path, cache));
            if result.is_err() {
                let _ = std::fs::remove_file(&stage.path);
            }
            result.map_err(|_| Error::Storage)?;
            Ok(snapshots)
        })
        .await
        .map_err(|_| Error::Closed)?
    }
    async fn fetch_text(&self) -> Result<String, Error> {
        for attempt in 0..3 {
            let source = self.options.source.trim_end_matches('/');
            let request = self
                .client
                .get(if source.ends_with("/api.json") {
                    source.to_owned()
                } else {
                    format!("{source}/api.json")
                })
                .and_then(|request| request.header("User-Agent", &self.options.user_agent));
            let response = match request {
                Ok(request) => request.send().await,
                Err(error) => Err(error),
            };
            let transient = match &response {
                Ok(response) => {
                    [408, 429, 500, 502, 503, 504].contains(&response.status().as_u16())
                }
                Err(error) => !matches!(
                    error,
                    cyper::Error::InvalidUrl(_)
                        | cyper::Error::BadScheme(_)
                        | cyper::Error::Http(_)
                        | cyper::Error::UrlParse(_)
                ),
            };
            if !transient || attempt == 2 {
                let response = response.map_err(|_| Error::Request)?;
                if !response.status().is_success() {
                    return Err(Error::Request);
                }
                return response.text().await.map_err(|_| Error::Request);
            }
            let mut random = [0; 8];
            ring::rand::SystemRandom::new()
                .fill(&mut random)
                .map_err(|_| Error::Request)?;
            let unit = (u64::from_be_bytes(random) >> 11) as f64 / 9007199254740992.0;
            let delay = 200.0 * 2_f64.powi(attempt) * (0.8 + 0.4 * unit);
            crate::exec::sleep(Duration::from_secs_f64(delay / 1000.0)).await;
        }
        Err(Error::Request)
    }
}
pub struct RefreshWorker {
    handle: Option<crate::exec::TaskHandle<()>>,
    error: see::sync::Receiver<Option<Error>>,
}
impl RefreshWorker {
    pub fn last_error(&self) -> Option<Error> {
        *self.error.borrow()
    }
    pub async fn shutdown(mut self) -> Result<(), Error> {
        let Some(mut handle) = self.handle.take() else {
            return Ok(());
        };
        if !handle.is_finished() {
            handle.abort();
        }
        match handle.await {
            Ok(()) => Ok(()),
            Err(error) if error.is_cancelled() => Ok(()),
            Err(error) => {
                if error.is_overloaded() {
                    tracing::warn!(
                        error = %error,
                        "models catalog refresh worker rejected due to core overload"
                    );
                }
                Err(Error::Closed)
            }
        }
    }
}
impl Drop for RefreshWorker {
    fn drop(&mut self) {
        if let Some(handle) = &mut self.handle {
            handle.abort();
        }
    }
}
pub fn cache_path(root: &std::path::Path, source: &str) -> PathBuf {
    if matches!(
        source.trim_end_matches('/'),
        "https://models.dev" | "https://models.dev/api.json"
    ) {
        return root.join("models.json");
    }
    let digest = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, source.as_bytes());
    root.join(format!(
        "models-{}.json",
        digest
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_RAW: &str = r#"{"openai":{"id":"openai","name":"OpenAI","env":["OPENAI_API_KEY"],"npm":"@ai-sdk/openai","models":{"gpt-lazy":{"id":"gpt-lazy","name":"GPT Lazy","release_date":"2026-01-01","attachment":false,"reasoning":false,"tool_call":true,"limit":{"context":128000,"output":8192}}}}}"#;

    #[compio::test]
    async fn bundled_raw_is_parsed_lazily_only_on_disk_miss() {
        let directory = std::env::temp_dir().join(format!(
            "ycoding-models-dev-lazy-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let cache = directory.join("models.json");
        std::fs::write(&cache, SAMPLE_RAW).unwrap();

        let disk_hit = Service::new(Options {
            source: "https://models.dev".into(),
            cache: cache.clone(),
            file: None,
            bundled: None,
            fetch: false,
            user_agent: "ycoding/test".into(),
        })
        .unwrap()
        .with_bundled_raw("{not valid json");
        assert_eq!(
            disk_hit.get().await.unwrap()[0].models[0].id,
            "gpt-lazy".into()
        );
        assert_eq!(
            disk_hit.read_only().unwrap()[0].models[0].id,
            "gpt-lazy".into()
        );

        let missing = directory.join("missing.json");
        let fallback = Service::new(Options {
            source: "https://models.dev".into(),
            cache: missing.clone(),
            file: None,
            bundled: None,
            fetch: false,
            user_agent: "ycoding/test".into(),
        })
        .unwrap()
        .with_bundled_raw(SAMPLE_RAW);
        assert_eq!(
            fallback.get().await.unwrap()[0].models[0].id,
            "gpt-lazy".into()
        );
        assert_eq!(
            fallback.read_only().unwrap()[0].models[0].id,
            "gpt-lazy".into()
        );

        let invalid = Service::new(Options {
            source: "https://models.dev".into(),
            cache: missing,
            file: None,
            bundled: None,
            fetch: false,
            user_agent: "ycoding/test".into(),
        })
        .unwrap()
        .with_bundled_raw("{not valid json");
        assert_eq!(invalid.get().await.unwrap_err(), Error::InvalidSource);
        assert_eq!(invalid.read_only().unwrap_err(), Error::InvalidSource);

        let _ = std::fs::remove_dir_all(&directory);
    }
}
