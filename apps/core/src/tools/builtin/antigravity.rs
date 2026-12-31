//! Local model discovery and gated advisory execution through Antigravity CLI.
//!
use std::{
    collections::{BTreeMap, HashSet},
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant, SystemTime},
};

use compio::process::Command;
use futures_util::io::AsyncReadExt as _;
use serde::Deserialize;
use ycoding_schema::{model, provider, session_event::ProfileBinding};

pub(crate) mod acp;
pub const PROVIDER_ID: &str = "antigravity";
pub const PACKAGE: &str = "antigravity-acp";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Route {
    #[default]
    Acp,
    OAuth,
}

impl Route {
    pub fn uses_cli(self) -> bool {
        self == Self::Acp
    }

    pub fn package(self) -> Option<&'static str> {
        match self {
            Self::Acp => Some(PACKAGE),
            Self::OAuth => None,
        }
    }
}

#[derive(Default)]
pub(crate) enum Run {
    #[default]
    Empty,
    Acp(Box<acp::Run>),
}

impl Run {
    pub(crate) async fn cancel(&mut self) {
        match std::mem::take(self) {
            Self::Empty => {}
            Self::Acp(mut run) => run.cancel().await,
        }
    }

    pub(crate) async fn downstream(
        &self,
        request: &ycoding_ai::llm::Request,
        current_input_ids: &[ycoding_schema::LosslessString],
    ) -> Option<crate::session::context_pressure::Downstream> {
        match self {
            Self::Empty => None,
            Self::Acp(run) => run.downstream(request, current_input_ids).await,
        }
    }

    pub(crate) async fn acp(&mut self) -> &mut acp::Run {
        if !matches!(self, Self::Acp(_)) {
            self.cancel().await;
            *self = Self::Acp(Box::default());
        }
        let Self::Acp(run) = self else {
            unreachable!("Run::Acp initialized")
        };
        run
    }
}

pub fn executable(path: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(path)
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join(if cfg!(windows) { "agy.exe" } else { "agy" }))
        .find(|candidate| {
            let Ok(metadata) = candidate.metadata() else {
                return false;
            };
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            }
            #[cfg(not(unix))]
            metadata.is_file()
        })
}

pub fn login(path: &OsStr, directory: &Path) -> std::io::Result<std::process::ExitStatus> {
    let program = executable(path).ok_or(std::io::ErrorKind::NotFound)?;
    std::process::Command::new(program)
        .args(["acp", "--login"])
        .current_dir(directory)
        .env_clear()
        .envs(environment())
        .envs(
            [
                "TERM",
                "DISPLAY",
                "WAYLAND_DISPLAY",
                "DBUS_SESSION_BUS_ADDRESS",
                "SSH_CONNECTION",
                "SSH_TTY",
            ]
            .into_iter()
            .filter_map(|key| std::env::var_os(key).map(|value| (key, value))),
        )
        .status()
}

fn valid_slug(slug: &str) -> bool {
    slug.starts_with(|ch: char| ch.is_ascii_alphanumeric())
        && slug
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-:".contains(&byte))
}

fn environment() -> impl Iterator<Item = (String, String)> {
    [
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "SYSTEMROOT",
        "USER",
        "LOGNAME",
        "PATH",
        "LANG",
        "LC_ALL",
        "TMPDIR",
        "TMP",
        "TEMP",
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "XDG_RUNTIME_DIR",
    ]
    .into_iter()
    .filter_map(|key| std::env::var(key).ok().map(|value| (key.to_owned(), value)))
}

const MAX_PROMPT_BYTES: usize = 16 * 1024;
const MAX_STREAM_BYTES: u64 = 128 * 1024;
const DEADLINE: Duration = Duration::from_secs(65);
const CATALOG_DEADLINE: Duration = Duration::from_secs(10);
const USAGE_DEADLINE: Duration = Duration::from_secs(10);
const CATALOG_FRESHNESS: Duration = Duration::from_secs(60);
const CATALOG_FAILURE_FRESHNESS: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("The selected Antigravity profile is unavailable.")]
    ProfileUnavailable,
    #[error("No verified official Antigravity CLI route is available for the selected profile.")]
    Unavailable,
    #[error("The official CLI account does not match the selected Antigravity profile.")]
    ProfileMismatch,
    #[error("Sign in with the official Antigravity CLI before using this profile.")]
    AuthenticationRequired,
    #[error("The official Antigravity CLI execution boundary could not be verified.")]
    ConfinementUnavailable,
    #[error("Enter a nonempty Antigravity prompt of at most 16 KiB.")]
    InvalidPrompt,
    #[error("The official Antigravity CLI could not complete this run.")]
    ExecutionFailed,
    #[error("The Antigravity CLI run timed out.")]
    TimedOut,
    #[error("Antigravity CLI output exceeded its bound.")]
    OutputLimit,
    #[error("Antigravity did not return a valid terminal response.")]
    InvalidResponse,
    #[error("Antigravity reported a terminal state other than success.")]
    Unsuccessful,
    #[error("Antigravity reported diagnostics. Tool completion is unconfirmed.")]
    Unconfirmed,
    #[error("Antigravity model discovery requires an absolute CLI path and working directory.")]
    InvalidCatalogLocation,
    #[error("The official Antigravity CLI could not confirm a model listing.")]
    CatalogUnavailable,
    #[error("The Antigravity CLI returned an unrecognized model listing.")]
    InvalidCatalog,
    #[error("The Antigravity CLI reported no models.")]
    EmptyCatalog,
    #[error("Select an Antigravity model from the CLI catalog without a saved credential profile.")]
    InvalidSelection,
    #[error("Select a listed variant for this Antigravity model.")]
    VariantRequired,
    #[error("The selected Antigravity model or variant is not in the CLI catalog.")]
    ModelUnavailable,
    #[error("Select an Antigravity model again; this Session uses the former agy provider code.")]
    ReselectionRequired,
    #[error("The official Antigravity CLI executable is unavailable.")]
    MissingExecutable,
    #[error("Antigravity could not start through ACP.")]
    AcpStartup,
    #[error("Session permissions or guardrails rejected the Antigravity launch.")]
    AcpPermission,
    #[error("Antigravity did not initialize a supported ACP session.")]
    AcpProtocol,
    #[error("Antigravity did not confirm the selected model and reasoning option.")]
    AcpSelection,
    #[error("Antigravity did not report a valid context capacity for the selected model.")]
    AcpCapacity,
    #[error("Antigravity ACP did not shut down cleanly.")]
    AcpCleanup,
    #[error(
        "The signed-in Antigravity session did not confirm an eligible Google AI Pro or Ultra subscription."
    )]
    SubscriptionRequired,
}

/// The exact model choices reported by the CLI's ambient configuration.
#[derive(Debug, PartialEq, Eq)]
pub struct AmbientModelCatalog {
    pub models: Vec<CatalogModel>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CatalogModel {
    pub slug: String,
    pub label: String,
}

pub struct CatalogChoice<'a> {
    pub slug: &'a str,
    pub label: &'a str,
    pub id: &'a str,
    pub name: &'a str,
    pub variant: Option<String>,
}

struct CatalogVariant<'a> {
    index: usize,
    option: String,
    base: Option<&'a str>,
}

impl AmbientModelCatalog {
    pub fn choices(&self) -> Vec<CatalogChoice<'_>> {
        let mut groups: BTreeMap<&str, Vec<CatalogVariant<'_>>> = BTreeMap::new();
        let mut choices = Vec::with_capacity(self.models.len());
        for (index, model) in self.models.iter().enumerate() {
            choices.push(CatalogChoice {
                slug: &model.slug,
                label: &model.label,
                id: &model.slug,
                name: &model.label,
                variant: None,
            });
            let annotated = model
                .label
                .strip_suffix(')')
                .and_then(|s| s.rsplit_once(" ("));
            let Some((name, option)) = annotated.or_else(|| {
                let (name, option) = model.label.rsplit_once(' ')?;
                if option.eq_ignore_ascii_case("high")
                    && let Some((family, modifier)) = name.rsplit_once(' ')
                    && modifier.eq_ignore_ascii_case("extra")
                {
                    return Some((family, "extra high"));
                }
                Some((name, option))
            }) else {
                continue;
            };
            let option = option.to_ascii_lowercase();
            let option = match option.as_str() {
                "extra" | "extra high" if model.slug.ends_with("-xhigh") => "xhigh".to_owned(),
                _ => option,
            };
            if name.is_empty()
                || !valid_slug(&option)
                || !matches!(option.as_str(), "low" | "medium" | "high" | "xhigh")
            {
                continue;
            }
            let base = model
                .slug
                .strip_suffix(&format!("-{option}"))
                .filter(|base| !base.is_empty());
            if annotated.is_none()
                && !name
                    .split_ascii_whitespace()
                    .collect::<Vec<_>>()
                    .join("-")
                    .eq_ignore_ascii_case(base.unwrap_or(&model.slug))
            {
                continue;
            }
            groups.entry(name).or_default().push(CatalogVariant {
                index,
                option,
                base,
            });
        }
        for (name, variants) in &groups {
            let Some(base) = variants.iter().find_map(|variant| variant.base) else {
                continue;
            };
            let mut options = HashSet::new();
            if !variants.iter().all(|variant| {
                options.insert(variant.option.as_str())
                    && match variant.base {
                        Some(candidate) => candidate == base,
                        None => self.models[variant.index].slug == base,
                    }
            }) || self.models.iter().enumerate().any(|(index, model)| {
                model.slug == base && !variants.iter().any(|variant| variant.index == index)
            }) || groups.iter().any(|(other, variants)| {
                other != name && variants.iter().any(|variant| variant.base == Some(base))
            }) {
                continue;
            }
            for variant in variants {
                let choice = &mut choices[variant.index];
                choice.id = base;
                choice.name = name;
                choice.variant = Some(variant.option.clone());
            }
        }
        choices
    }

    pub(crate) fn resolve(&self, selection: &model::Ref) -> Result<CatalogChoice<'_>, Error> {
        let id = selection.id.as_str().ok_or(Error::InvalidSelection)?;
        let variant = selection
            .variant
            .as_ref()
            .map(|value| value.as_str().ok_or(Error::InvalidSelection))
            .transpose()?;
        let mut has_id = false;
        for choice in self.choices().into_iter().filter(|choice| choice.id == id) {
            has_id = true;
            if choice.variant.as_deref() == variant {
                return Ok(choice);
            }
        }
        Err(if has_id && variant.is_none() {
            Error::VariantRequired
        } else {
            Error::ModelUnavailable
        })
    }
}

pub fn selected_for(selection: &model::Ref, route: Route) -> bool {
    route.uses_cli()
        && matches!(selection.provider_id.0.as_str(), Some(PROVIDER_ID | "agy"))
        && selection.id.as_str() != Some("headless")
}

pub(crate) fn selected(selection: &model::Ref) -> bool {
    selected_for(selection, Route::Acp)
}

pub(crate) fn antigravity_allowed(
    catalog: &crate::resources::catalog::Catalog,
    target: &model::Ref,
) -> bool {
    catalog.uses_antigravity_cli(target)
        && catalog.provider_permitted(&target.provider_id)
        && configured_model_allowed(catalog, &target.id)
}

fn configured_model_allowed(catalog: &crate::resources::catalog::Catalog, id: &model::Id) -> bool {
    !catalog
        .providers
        .iter()
        .filter(|record| record.provider.id.0.as_str() == Some(PROVIDER_ID))
        .flat_map(|record| &record.models)
        .any(|model| &model.id == id && !model.enabled)
}

#[derive(Clone)]
pub struct CatalogSource {
    executable: ExecutableSource,
    directory: Option<PathBuf>,
    state: Arc<CatalogState>,
}

#[derive(Clone)]
enum ExecutableSource {
    Fixed(Option<PathBuf>),
    Search(OsString),
}

#[derive(Clone, PartialEq, Eq)]
struct Executable {
    path: PathBuf,
    modified: Option<SystemTime>,
    size: u64,
    #[cfg(unix)]
    inode: (u64, u64),
}

#[derive(Default)]
struct CatalogState {
    refresh: Arc<maitake_sync::Mutex<()>>,
    observation: Mutex<Observation>,
}

#[derive(Clone, Default)]
struct Observation {
    executable: Option<Executable>,
    checked: Option<Instant>,
    inventory: Option<Arc<LinkedCatalog>>,
    failure: Option<Error>,
}

pub struct LinkedCatalog {
    pub(crate) executable: PathBuf,
    pub(crate) link: Arc<()>,
    tier: acp::Tier,
    catalog: AmbientModelCatalog,
    capacities: BTreeMap<String, i64>,
}

impl Default for CatalogSource {
    fn default() -> Self {
        Self::new(None, None)
    }
}

impl CatalogSource {
    pub fn new(executable: Option<PathBuf>, directory: Option<PathBuf>) -> Self {
        Self {
            executable: ExecutableSource::Fixed(executable),
            directory,
            state: Default::default(),
        }
    }

    pub fn local(path: OsString, directory: Option<PathBuf>) -> Self {
        Self {
            executable: ExecutableSource::Search(path),
            directory,
            state: Default::default(),
        }
    }

    pub fn permitted(&self, catalog: &crate::resources::catalog::Catalog) -> bool {
        catalog.provider_policy_allows(&provider::Id(PROVIDER_ID.into()))
    }

    #[cfg(unix)]
    pub(crate) async fn image_candidate(&self) -> bool {
        let Some(executable) = self.executable().await else {
            return false;
        };
        let current = self.observation();
        current.executable.as_ref() != Some(&executable)
            || !matches!(
                current.failure,
                Some(Error::AuthenticationRequired | Error::SubscriptionRequired)
            )
    }

    async fn executable(&self) -> Option<Executable> {
        let source = self.executable.clone();
        crate::exec::spawn_blocking(move || Self::stat_executable(&source))
            .await
            .ok()
            .flatten()
    }

    fn stat_executable(source: &ExecutableSource) -> Option<Executable> {
        let path = match source {
            ExecutableSource::Fixed(path) => path.clone()?,
            ExecutableSource::Search(path) => executable(path)?,
        };
        if !path.is_absolute() {
            return None;
        }
        let path = path.canonicalize().ok()?;
        let metadata = path.metadata().ok()?;
        if !metadata.is_file() {
            return None;
        }
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Some(Executable {
            path,
            modified: metadata.modified().ok(),
            size: metadata.len(),
            #[cfg(unix)]
            inode: (metadata.dev(), metadata.ino()),
        })
    }

    fn observation(&self) -> std::sync::MutexGuard<'_, Observation> {
        self.state
            .observation
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub async fn connect(&self) -> Result<Arc<LinkedCatalog>, Error> {
        let current = self.check(true, true).await;
        if let Some(failure) = current.failure {
            return Err(failure);
        }
        current.inventory.ok_or(Error::CatalogUnavailable)
    }

    pub async fn discover(&self) -> Option<Arc<LinkedCatalog>> {
        self.check(false, true).await.inventory
    }

    pub(crate) fn invalidate(&self, catalog: &LinkedCatalog, failure: &Error) {
        if !matches!(
            failure,
            Error::AuthenticationRequired | Error::SubscriptionRequired
        ) {
            return;
        }
        let mut current = self.observation();
        if current
            .inventory
            .as_ref()
            .is_some_and(|inventory| Arc::ptr_eq(&inventory.link, &catalog.link))
        {
            current.inventory = None;
            current.checked = Some(Instant::now());
            current.failure = Some(failure.clone());
        }
    }

    async fn check(&self, force: bool, background: bool) -> Observation {
        let requested = self.observation().clone();
        let refresh = match self.state.refresh.clone().try_lock_owned() {
            Ok(refresh) => refresh,
            Err(_) => {
                if !force
                    && requested.inventory.is_some()
                    && requested.executable == self.executable().await
                {
                    return requested;
                }
                self.state.refresh.clone().lock_owned().await
            }
        };
        let executable = self.executable().await;
        let previous = self.observation().clone();
        if previous.executable == executable
            && previous.checked.is_some_and(|checked| {
                if force {
                    Some(checked) != requested.checked
                } else if previous.failure.is_some() {
                    checked.elapsed() < CATALOG_FAILURE_FRESHNESS
                } else {
                    checked.elapsed() < CATALOG_FRESHNESS
                }
            })
        {
            return previous;
        }
        let cached = (background
            && !force
            && previous.executable == executable
            && previous.inventory.is_some())
        .then(|| previous.clone());
        let source = self.clone();
        let (tx, rx) = futures_channel::oneshot::channel();
        let discovery = async move {
            let _refresh = refresh;
            let _ = tx.send(source.refresh(executable, previous).await);
        };
        // Catalog reads arrive on the thread serving the client connection. Discovery starts
        // `agy` processes and an ACP probe whose I/O tasks stay on the thread that spawns them,
        // so it runs on a pool worker and outlives the reader that asked for it. A refused
        // dispatch drops the discovery, which settles this read as unavailable below.
        match crate::exec::CorePool::global() {
            Some(pool) => {
                if let Ok(task) = pool.try_spawn_round_robin(discovery) {
                    task.detach();
                }
            }
            None => crate::exec::spawn(discovery).detach(),
        }
        if let Some(cached) = cached {
            return cached;
        }
        rx.await.unwrap_or_else(|_| Observation {
            failure: Some(Error::CatalogUnavailable),
            ..Default::default()
        })
    }

    async fn refresh(&self, executable: Option<Executable>, previous: Observation) -> Observation {
        let result = async {
            let executable = executable.as_ref().ok_or(Error::MissingExecutable)?;
            let directory = self
                .directory
                .as_deref()
                .ok_or(Error::InvalidCatalogLocation)?;
            let catalog = ambient_models(&executable.path, directory).await?;
            if catalog.models.is_empty() {
                return Err(Error::EmptyCatalog);
            }
            let model_ids: Vec<String> = catalog
                .choices()
                .into_iter()
                .filter(|choice| choice.id != "headless")
                .map(|choice| choice.id.to_owned())
                .collect();
            let (tier, capacities) =
                acp::verify_subscription_with_capacities(&executable.path, &model_ids).await?;
            Ok((catalog, tier, capacities, executable.path.clone()))
        }
        .await;
        let executable_now = self.executable().await;
        let mut current = self.observation();
        if current.checked != previous.checked && current.executable == executable {
            return current.clone();
        }
        let checked = Some(Instant::now());
        let inventory = previous
            .inventory
            .filter(|_| previous.executable == executable);
        let (inventory, failure) = if executable != executable_now {
            (None, Some(Error::MissingExecutable))
        } else {
            match result {
                Ok((catalog, tier, capacities, path)) => {
                    let link = inventory
                        .filter(|known| known.tier == tier)
                        .map(|known| known.link.clone())
                        .unwrap_or_default();
                    (
                        Some(Arc::new(LinkedCatalog {
                            executable: path,
                            link,
                            tier,
                            catalog,
                            capacities,
                        })),
                        None,
                    )
                }
                Err(
                    error @ (Error::AuthenticationRequired
                    | Error::SubscriptionRequired
                    | Error::EmptyCatalog
                    | Error::MissingExecutable
                    | Error::InvalidCatalogLocation),
                ) => (None, Some(error)),
                Err(error) => (inventory, Some(error)),
            }
        };
        *current = Observation {
            executable,
            checked,
            inventory,
            failure,
        };
        current.clone()
    }

    pub(crate) async fn selection(
        &self,
        selection: &model::Ref,
    ) -> Result<Arc<LinkedCatalog>, Error> {
        if selection.provider_id.0.as_str() == Some("agy") {
            return Err(Error::ReselectionRequired);
        }
        if !selected(selection) || selection.profile.is_some() {
            return Err(Error::InvalidSelection);
        }
        let current = self.observation().clone();
        if current.executable != self.executable().await {
            return Err(Error::CatalogUnavailable);
        }
        current
            .inventory
            .ok_or_else(|| current.failure.unwrap_or(Error::CatalogUnavailable))
    }

    pub async fn usage(&self) -> Result<Vec<u8>, Error> {
        let executable = self.executable().await.ok_or(Error::MissingExecutable)?;
        let directory = self
            .directory
            .as_deref()
            .ok_or(Error::InvalidCatalogLocation)?;
        usage(&executable.path, directory).await
    }

    pub(crate) async fn executable_path(&self) -> Result<PathBuf, Error> {
        self.executable()
            .await
            .map(|executable| executable.path)
            .ok_or(Error::MissingExecutable)
    }

    pub(crate) async fn selection_authorized(
        &self,
        selection: &model::Ref,
        executable: &Path,
    ) -> Result<Arc<LinkedCatalog>, Error> {
        if !selected(selection) || selection.profile.is_some() {
            return Err(Error::InvalidSelection);
        }
        if self.executable_path().await? != executable {
            return Err(Error::MissingExecutable);
        }
        let current = self.check(false, false).await;
        let catalog = current
            .inventory
            .ok_or_else(|| current.failure.unwrap_or(Error::CatalogUnavailable))?;
        if catalog.executable != executable {
            return Err(Error::MissingExecutable);
        }
        Ok(catalog)
    }
}

impl LinkedCatalog {
    pub fn provider(&self) -> provider::Info {
        self.provider_for(Route::Acp)
    }

    pub fn provider_for(&self, route: Route) -> provider::Info {
        provider::Info {
            id: provider::Id(PROVIDER_ID.into()),
            name: "Antigravity".into(),
            package: route.package().unwrap_or(PACKAGE).into(),
            integration_id: None,
            disabled: None,
            overlays: provider::Overlays {
                settings: None,
                headers: None,
                body: None,
            },
        }
    }

    pub fn models(&self) -> Result<Vec<model::Info>, Error> {
        self.models_for(Route::Acp)
    }

    pub fn models_for_catalog(
        &self,
        catalog: &crate::resources::catalog::Catalog,
    ) -> Result<Vec<model::Info>, Error> {
        if !catalog.antigravity_route().uses_cli()
            || !catalog.provider_permitted(&provider::Id(PROVIDER_ID.into()))
        {
            return Ok(Vec::new());
        }
        let mut models = self.models_for(catalog.antigravity_route())?;
        models.retain(|model| configured_model_allowed(catalog, &model.id));
        for model in &mut models {
            catalog.cap_model_context_window(model);
        }
        Ok(models)
    }

    pub fn models_for(&self, route: Route) -> Result<Vec<model::Info>, Error> {
        let package = route.package().unwrap_or(PACKAGE);
        let mut models = BTreeMap::new();
        for choice in self.catalog.choices() {
            if choice.id == "headless" {
                continue;
            }
            let model = match models.entry(choice.id) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let mut model = crate::resources::catalog::empty_model(
                        provider::Id(PROVIDER_ID.into()),
                        choice.id.into(),
                    )
                    .map_err(|_| Error::InvalidCatalog)?;
                    model.name = choice.name.into();
                    model.package = Some(package.into());
                    model.enabled = false;
                    if let Some(&capacity) = self.capacities.get(choice.id)
                        && let Ok(context) = ycoding_schema::schema::Int::new(capacity)
                    {
                        model.limit.context = context;
                    }
                    model.capabilities.tools = true;
                    model.capabilities.input.push("text".into());
                    model.capabilities.output.push("text".into());
                    entry.insert(model)
                }
            };
            if let Some(variant) = choice.variant {
                model.variants.push(ycoding_schema::model::Variant {
                    id: variant.as_str().into(),
                    settings: None,
                    headers: None,
                    body: None,
                });
            } else {
                model.enabled = true;
                model.model_id = choice.slug.into();
            }
        }
        for model in models.values_mut() {
            model
                .variants
                .sort_by_key(|variant| match variant.id.as_str() {
                    Some("low") => 0,
                    Some("medium") => 1,
                    Some("high") => 2,
                    Some("xhigh") => 3,
                    _ => 4,
                });
        }
        Ok(models.into_values().collect())
    }

    pub(crate) fn resolve(&self, selection: &model::Ref) -> Result<CatalogChoice<'_>, Error> {
        self.catalog.resolve(selection)
    }
}

/// Run the CLI model listing using a caller-trusted executable and working directory.
/// The process inherits the local CLI environment. This lookup conveys no verified
/// account identity, profile binding, effort metadata, or execution capability.
pub async fn ambient_models(
    executable: &Path,
    directory: &Path,
) -> Result<AmbientModelCatalog, Error> {
    if !executable.is_absolute() || !directory.is_absolute() {
        return Err(Error::InvalidCatalogLocation);
    }
    let mut command = Command::new(executable);
    command
        .args(["--settings", r#"{"modelProvider":""}"#, "models"])
        .current_dir(directory)
        .env_clear()
        .envs(environment());
    let (success, stdout, stderr) = output(&mut command, CATALOG_DEADLINE).await?;
    if signed_out(&stdout, &stderr) {
        return Err(Error::AuthenticationRequired);
    }
    let progress_only = std::str::from_utf8(&stderr).ok().is_some_and(|text| {
        text.lines()
            .all(|line| line.trim().is_empty() || line.trim() == "Fetching available models...")
    });
    if !success || !progress_only {
        return Err(Error::CatalogUnavailable);
    }
    parse_catalog(&stdout)
}

fn signed_out(stdout: &[u8], stderr: &[u8]) -> bool {
    [stdout, stderr].into_iter().any(|stream| {
        std::str::from_utf8(stream).ok().is_some_and(|text| {
            text.lines().any(|line| matches!(line.trim().strip_prefix("Error: ").unwrap_or(line.trim()),
                "Please sign in to view available models. Launch the CLI without arguments to sign in."
                | "You are not logged into Antigravity."
            ))
        })
    })
}

pub async fn usage(executable: &Path, directory: &Path) -> Result<Vec<u8>, Error> {
    if !executable.is_absolute() || !directory.is_absolute() {
        return Err(Error::InvalidCatalogLocation);
    }
    let mut command = Command::new(executable);
    command
        .args(["usage", "--json"])
        .current_dir(directory)
        .env_clear()
        .envs(environment());
    let (success, stdout, stderr) = output(&mut command, USAGE_DEADLINE).await?;
    if signed_out(&stdout, &stderr) {
        return Err(Error::AuthenticationRequired);
    }
    if !success {
        return Err(Error::ExecutionFailed);
    }
    Ok(stdout)
}

pub async fn ambient_connection(
    executable: &Path,
    directory: &Path,
) -> Result<AmbientModelCatalog, Error> {
    let catalog = ambient_models(executable, directory).await?;
    if catalog.models.is_empty() {
        return Ok(catalog);
    }
    acp::verify_subscription(executable).await?;
    Ok(catalog)
}

pub async fn ambient_connection_with_selection(
    executable: &Path,
    directory: &Path,
    selection: Option<&model::Ref>,
) -> Result<(AmbientModelCatalog, Option<i64>), Error> {
    let catalog = ambient_models(executable, directory).await?;
    if catalog.models.is_empty() {
        return Ok((catalog, None));
    }
    let choice = selection
        .filter(|selection| {
            selection.provider_id.0.as_str() == Some(PROVIDER_ID)
                && selected(selection)
                && selection.profile.is_none()
        })
        .and_then(|selection| {
            catalog
                .resolve(selection)
                .ok()
                .map(|choice| (selection, choice.slug))
        });
    let capacity = acp::verify_selection(executable, choice).await?;
    Ok((catalog, capacity))
}

fn parse_catalog(stdout: &[u8]) -> Result<AmbientModelCatalog, Error> {
    let text = std::str::from_utf8(stdout).map_err(|_| Error::InvalidCatalog)?;
    let mut models = Vec::new();
    let mut slugs = HashSet::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let (slug, label) = line
            .split_once('\t')
            .or_else(|| line.split_once("  "))
            .ok_or(Error::InvalidCatalog)?;
        let label = label.trim_start_matches(' ');
        if !valid_slug(slug)
            || label.is_empty()
            || label.chars().any(char::is_control)
            || !slugs.insert(slug)
        {
            return Err(Error::InvalidCatalog);
        }
        models.push(CatalogModel {
            slug: slug.into(),
            label: label.into(),
        });
    }
    Ok(AmbientModelCatalog { models })
}

struct VerifiedProcess {
    binding: ProfileBinding,
    executable: PathBuf,
    directory: PathBuf,
    authenticated: bool,
    confined: bool,
}

fn resolve_profile(_selected: &ProfileBinding) -> Result<VerifiedProcess, Error> {
    // The public CLI contract supports local sign-in but exposes neither an
    // exact personal account selector nor an identity-bound run receipt.
    // A PATH executable and a cached account do not establish that binding.
    Err(Error::Unavailable)
}

/// Run through a verified official capability, with no fallback to another account.
pub async fn advise(selected: &ProfileBinding, prompt: &str) -> Result<String, Error> {
    run(selected, prompt, resolve_profile).await
}

async fn run(
    selected: &ProfileBinding,
    prompt: &str,
    resolve: impl FnOnce(&ProfileBinding) -> Result<VerifiedProcess, Error>,
) -> Result<String, Error> {
    let prompt = prompt.trim();
    if prompt.is_empty()
        || prompt.starts_with(['/', '-'])
        || prompt.contains('\0')
        || prompt.len() > MAX_PROMPT_BYTES
    {
        return Err(Error::InvalidPrompt);
    }

    let process = resolve(selected)?;
    if process.binding != *selected {
        return Err(Error::ProfileMismatch);
    }
    if !process.authenticated {
        return Err(Error::AuthenticationRequired);
    }
    if !process.confined || !process.executable.is_absolute() || !process.directory.is_absolute() {
        return Err(Error::ConfinementUnavailable);
    }

    let mut command = Command::new(process.executable);
    command
        .args([
            "--mode",
            "plan",
            "--sandbox",
            "--disable-slash-commands",
            "--output-format",
            "json",
            "--print-timeout",
            "60s",
            "-p",
            prompt,
        ])
        .current_dir(process.directory)
        .env_clear();
    let (success, stdout, stderr) = output(&mut command, DEADLINE).await?;
    response(success, &stdout, &stderr)
}

async fn output(
    command: &mut Command,
    deadline: Duration,
) -> Result<(bool, Vec<u8>, Vec<u8>), Error> {
    let _ = command.stdin(Stdio::null());
    let _ = command.stdout(Stdio::piped());
    let _ = command.stderr(Stdio::piped());
    #[cfg(unix)]
    command.process_group(0);
    let mut child = crate::platform::process::tree::Owned::new(
        command.spawn().map_err(|_| Error::ExecutionFailed)?,
        cfg!(unix),
    );
    let stdout = child.stdout.take().ok_or(Error::ExecutionFailed)?;
    let stderr = child.stderr.take().ok_or(Error::ExecutionFailed)?;

    let settled = crate::exec::timeout(deadline, async {
        futures_util::try_join!(
            read_bounded(pipe_reader(stdout)),
            read_bounded(pipe_reader(stderr)),
            async { child.wait().await.map_err(|_| Error::ExecutionFailed) }
        )
    })
    .await;

    let error = match settled {
        Ok(Ok((stdout, stderr, status))) => return Ok((status.success(), stdout, stderr)),
        Ok(Err(error)) => error,
        Err(_) => Error::TimedOut,
    };
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        let _ = child.start_kill();
    }
    let _ = child.wait().await;
    Err(error)
}

struct PipeReader {
    rx: futures_channel::mpsc::Receiver<std::io::Result<Vec<u8>>>,
    buf: Vec<u8>,
    pos: usize,
    eof: bool,
}

fn pipe_reader<R: compio::io::AsyncRead + 'static>(mut stream: R) -> PipeReader {
    use futures_util::SinkExt as _;
    let (mut tx, rx) = futures_channel::mpsc::channel(16);
    compio::runtime::spawn(async move {
        loop {
            let compio::BufResult(res, buf) = stream.read(Vec::with_capacity(8192)).await;
            match res {
                Ok(0) => break,
                Ok(_) => {
                    if tx.send(Ok(buf)).await.is_err() {
                        break;
                    }
                }
                Err(error) => {
                    let _ = tx.send(Err(error)).await;
                    break;
                }
            }
        }
    })
    .detach();
    PipeReader {
        rx,
        buf: Vec::new(),
        pos: 0,
        eof: false,
    }
}

impl futures_util::io::AsyncRead for PipeReader {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut [u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        use futures_util::Stream as _;
        loop {
            if self.pos < self.buf.len() {
                let available = &self.buf[self.pos..];
                let n = available.len().min(buf.len());
                buf[..n].copy_from_slice(&available[..n]);
                self.pos += n;
                if self.pos == self.buf.len() {
                    self.buf.clear();
                    self.pos = 0;
                }
                return std::task::Poll::Ready(Ok(n));
            }
            if self.eof {
                return std::task::Poll::Ready(Ok(0));
            }
            match std::pin::Pin::new(&mut self.rx).poll_next(cx) {
                std::task::Poll::Pending => return std::task::Poll::Pending,
                std::task::Poll::Ready(None) => {
                    self.eof = true;
                    return std::task::Poll::Ready(Ok(0));
                }
                std::task::Poll::Ready(Some(Err(error))) => {
                    self.eof = true;
                    return std::task::Poll::Ready(Err(error));
                }
                std::task::Poll::Ready(Some(Ok(chunk))) => {
                    self.buf = chunk;
                    self.pos = 0;
                }
            }
        }
    }
}

async fn read_bounded(stream: impl futures_util::io::AsyncRead + Unpin) -> Result<Vec<u8>, Error> {
    let mut output = Vec::new();
    futures_util::io::copy(stream.take(MAX_STREAM_BYTES + 1), &mut output)
        .await
        .map_err(|_| Error::ExecutionFailed)?;
    if output.len() as u64 > MAX_STREAM_BYTES {
        return Err(Error::OutputLimit);
    }
    Ok(output)
}

#[derive(Deserialize)]
struct Envelope {
    status: String,
    response: Option<String>,
    error: Option<serde_json::Value>,
}

fn response(exit_success: bool, stdout: &[u8], stderr: &[u8]) -> Result<String, Error> {
    let result: Envelope = serde_json::from_slice(stdout).map_err(|_| Error::InvalidResponse)?;
    if !exit_success || result.status != "SUCCESS" || result.error.is_some() {
        return Err(Error::Unsuccessful);
    }
    // A soft permission denial can still exit zero with a response, and its
    // stderr diagnostic has no documented machine-readable denial schema.
    if stderr.iter().any(|byte| !byte.is_ascii_whitespace()) {
        return Err(Error::Unconfirmed);
    }
    result
        .response
        .filter(|text| !text.trim().is_empty())
        .ok_or(Error::InvalidResponse)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use futures_util::FutureExt;
    use std::{
        fs,
        os::unix::fs::{DirBuilderExt, PermissionsExt as _},
        sync::atomic::{AtomicUsize, Ordering},
    };
    use ycoding_schema::{LosslessString, credential, integration_id, model, provider, schema};

    fn binding(profile: &str, generation: i64) -> ProfileBinding {
        ProfileBinding {
            provider_id: provider::Id("antigravity".into()),
            integration_id: integration_id::IntegrationId::new(LosslessString::from("antigravity"))
                .unwrap(),
            profile: model::ProfileName(profile.into()),
            credential_id: credential::Id("credential_fixture".into()),
            account_generation: schema::NonNegativeInt::new(generation).unwrap(),
        }
    }

    #[test]
    fn route_selection_switches_between_acp_and_oauth() {
        assert_eq!(Route::default(), Route::Acp);
        assert!(Route::Acp.uses_cli());
        assert!(!Route::OAuth.uses_cli());
        assert_eq!(Route::Acp.package(), Some(PACKAGE));
        assert_eq!(Route::OAuth.package(), None);

        let model = model_ref("gemini-4-neon", Some("high"));
        assert!(selected_for(&model, Route::Acp));
        assert!(!selected_for(&model, Route::OAuth));
        assert!(selected(&model));

        let headless = model_ref("headless", None);
        assert!(!selected_for(&headless, Route::Acp));
        assert!(!selected_for(&headless, Route::OAuth));
        assert!(!selected(&headless));

        let mut legacy = model_ref("gemini-4-neon", Some("high"));
        legacy.provider_id = provider::Id("agy".into());
        assert!(selected_for(&legacy, Route::Acp));
        assert!(!selected_for(&legacy, Route::OAuth));
        assert!(selected(&legacy));
    }

    #[test]
    fn picker_distinguishes_variant_only_cli_families_from_configured_denials() {
        use crate::resources::catalog::Catalog;
        let linked = LinkedCatalog {
            executable: PathBuf::new(),
            link: Arc::new(()),
            tier: acp::Tier::Pro,
            catalog: parse_catalog(
                b"gemini-4-hydrogen\tGemini 4 Hydrogen (High)\n\
                  gemini-4-hydrogen-medium\tGemini 4 Hydrogen (Medium)\n\
                  gemini-4-neon-low\tGemini 4 Neon (Low)\n\
                  new-model\tFresh model\n",
            )
            .unwrap(),
            capacities: BTreeMap::new(),
        };
        let mut catalog = Catalog::new(vec![]);
        catalog
            .configure(&[ycoding_schema::parse_json(
                r#"{"providers":{"antigravity":{"models":{"gemini-4-neon":{"disabled":true}}}}}"#,
            )
            .unwrap()])
            .unwrap();
        let visible = linked.models_for_catalog(&catalog).unwrap();
        assert_eq!(visible.len(), 2);
        assert_eq!(visible[0].id.as_str(), Some("gemini-4-hydrogen"));
        assert!(!visible[0].enabled);
        assert_eq!(visible[0].variants.len(), 2);
        assert_eq!(visible[1].id.as_str(), Some("new-model"));
        assert!(visible[1].enabled);
        for variant in ["high", "medium"] {
            let selected = model_ref("gemini-4-hydrogen", Some(variant));
            assert!(antigravity_allowed(&catalog, &selected));
            assert!(linked.resolve(&selected).is_ok());
        }
        assert!(matches!(
            linked.resolve(&model_ref("gemini-4-hydrogen", None)),
            Err(Error::VariantRequired)
        ));
        assert!(!antigravity_allowed(
            &catalog,
            &model_ref("gemini-4-neon", Some("low"))
        ));
        catalog.set_disabled(&provider::Id(PROVIDER_ID.into()), true);
        assert!(linked.models_for_catalog(&catalog).unwrap().is_empty());
    }

    #[test]
    fn catalog_resolves_only_reported_model_and_variant_pairs() {
        let catalog = parse_catalog(
            b"gemini-4-neon-low\tGemini 4 Neon Low\n\
              gemini-4-neon\tGemini 4 Neon High\n\
              gemini-4-neon-xhigh\tGemini 4 Neon Extra High\n\
              one-low\tOne (Low)\n\
              gemini-4-pro\tGemini 4 Pro\n\
              single.v1:free_2\tExact irregular label\n\
              version-preview\tVersion Preview\n\
              other-high\tTwo (High)\n\
              different-low\tTwo (Low)\n",
        )
        .unwrap();
        for (id, variant, slug) in [
            ("gemini-4-neon", Some("low"), "gemini-4-neon-low"),
            ("gemini-4-neon", Some("high"), "gemini-4-neon"),
            ("gemini-4-neon", Some("xhigh"), "gemini-4-neon-xhigh"),
            ("one", Some("low"), "one-low"),
            ("gemini-4-pro", None, "gemini-4-pro"),
            ("single.v1:free_2", None, "single.v1:free_2"),
            ("version-preview", None, "version-preview"),
            ("other-high", None, "other-high"),
            ("different-low", None, "different-low"),
        ] {
            assert_eq!(
                catalog
                    .resolve(&model_ref(id, variant))
                    .map(|choice| choice.slug),
                Ok(slug)
            );
        }
        assert_eq!(
            catalog
                .resolve(&model_ref("gemini-4-neon", None))
                .map(|choice| choice.slug),
            Err(Error::VariantRequired)
        );
        assert_eq!(
            catalog
                .resolve(&model_ref("gemini-4-neon", Some("unsupported")))
                .map(|choice| choice.slug),
            Err(Error::ModelUnavailable)
        );
        assert_eq!(
            catalog
                .resolve(&model_ref("gemini-4-neon-low", None))
                .map(|choice| choice.slug),
            Err(Error::ModelUnavailable)
        );
    }

    #[test]
    fn catalog_keeps_non_thought_parenthesized_models_separate_in_full_listing() {
        let catalog = parse_catalog(
            b"gemini-4-neon\tGemini 4 Neon (High)\n\
              gemini-4-neon-xhigh\tGemini 4 Neon (XHigh)\n\
              gemini-4-neon-medium\tGemini 4 Neon (Medium)\n\
              gemini-4-neon-low\tGemini 4 Neon (Low)\n\
              gemini-4-carbon\tGemini 4 Carbon (High)\n\
              gemini-4-carbon-xhigh\tGemini 4 Carbon (XHigh)\n\
              gemini-4-carbon-medium\tGemini 4 Carbon (Medium)\n\
              gemini-4-carbon-low\tGemini 4 Carbon (Low)\n\
              gemini-4-argon\tGemini 4 Argon (High)\n\
              gemini-4-argon-medium\tGemini 4 Argon (Medium)\n\
              gemini-4-argon-low\tGemini 4 Argon (Low)\n\
              claude-opus-5-5\tClaude Opus 5.5 (High)\n\
              claude-opus-5-5-medium\tClaude Opus 5.5 (Medium)\n\
              claude-opus-5-5-low\tClaude Opus 5.5 (Low)\n\
              claude-fable-5-1\tClaude Fable 5.1 (High)\n\
              claude-fable-5-1-medium\tClaude Fable 5.1 (Medium)\n\
              claude-fable-5-1-low\tClaude Fable 5.1 (Low)\n\
              gemini-pro-orchestrator-neon\tOrchestrator (Neon)\n\
              gemini-pro-orchestrator\tOrchestrator (Carbon)\n\
              gemini-pro-orchestrator-argon\tOrchestrator (Argon)\n",
        )
        .unwrap();
        assert_eq!(catalog.models.len(), 20);
        let choices = catalog.choices();
        let mut grouped: BTreeMap<&str, Vec<Option<&str>>> = BTreeMap::new();
        for choice in &choices {
            grouped
                .entry(choice.id)
                .or_default()
                .push(choice.variant.as_deref());
        }
        assert_eq!(grouped.len(), 8);
        assert_eq!(
            grouped["gemini-4-neon"],
            [Some("high"), Some("xhigh"), Some("medium"), Some("low")]
        );
        assert_eq!(
            grouped["gemini-4-carbon"],
            [Some("high"), Some("xhigh"), Some("medium"), Some("low")]
        );
        assert_eq!(
            grouped["gemini-4-argon"],
            [Some("high"), Some("medium"), Some("low")]
        );
        assert_eq!(
            grouped["claude-opus-5-5"],
            [Some("high"), Some("medium"), Some("low")]
        );
        assert_eq!(
            grouped["claude-fable-5-1"],
            [Some("high"), Some("medium"), Some("low")]
        );
        for (slug, name) in [
            ("gemini-pro-orchestrator-neon", "Orchestrator (Neon)"),
            ("gemini-pro-orchestrator", "Orchestrator (Carbon)"),
            ("gemini-pro-orchestrator-argon", "Orchestrator (Argon)"),
        ] {
            assert_eq!(grouped[slug], [None]);
            let resolved = catalog.resolve(&model_ref(slug, None)).unwrap();
            assert_eq!(resolved.id, slug);
            assert_eq!(resolved.slug, slug);
            assert_eq!(resolved.name, name);
            assert_eq!(resolved.variant, None);
        }
    }

    fn model_ref(id: &str, variant: Option<&str>) -> model::Ref {
        model::Ref {
            provider_id: provider::Id(PROVIDER_ID.into()),
            id: id.into(),
            variant: variant.map(Into::into),
            profile: None,
        }
    }

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
            let directory = std::env::temp_dir().join(format!(
                "ycoding-antigravity-fixture-{}-{sequence}",
                std::process::id()
            ));
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&directory)
                .unwrap();
            Self(directory)
        }

        fn executable(&self, script: &str) -> PathBuf {
            let executable = self.0.join("synthetic-approval");
            fs::write(&executable, format!("#!/bin/sh\n{script}\n")).unwrap();
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
            executable
        }

        fn verified(&self, binding: ProfileBinding, executable: PathBuf) -> VerifiedProcess {
            VerifiedProcess {
                binding,
                executable,
                directory: self.0.clone(),
                authenticated: true,
                confined: true,
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[compio::test]
    async fn catalog_runs_only_models_and_preserves_exact_choices() {
        let fixture = Fixture::new();
        let executable = fixture.executable(
            r#"
[ "$#" -eq 3 ] && [ "$1" = --settings ] && [ "$2" = '{"modelProvider":""}' ] && [ "$3" = models ] && [ -f marker ] || exit 9
if read -r input; then exit 8; fi
printf '%s\n' 'fixture-1.2-high   Fixture 1.2 (High)' 'fixture-1.2-low    Fixture 1.2 (Low)' 'third_choice      Choix privé'
"#,
        );
        fs::write(fixture.0.join("marker"), "").unwrap();
        let catalog = ambient_models(&executable, &fixture.0).await.unwrap();
        let choices: Vec<_> = catalog
            .models
            .iter()
            .map(|model| (model.slug.as_str(), model.label.as_str()))
            .collect();
        assert_eq!(
            choices,
            [
                ("fixture-1.2-high", "Fixture 1.2 (High)"),
                ("fixture-1.2-low", "Fixture 1.2 (Low)"),
                ("third_choice", "Choix privé"),
            ]
        );
        assert_eq!(
            advise(&binding("personal-a", 3), "Choose a color.").await,
            Err(Error::Unavailable)
        );
    }

    fn acp_fixture_script() -> String {
        include_str!("../../../tests/fixtures/antigravity/acp.sh").replace(
            "*) exit 9 ;;\nesac",
            "'{\"modelProvider\":\"\",\"useG1Credits\":false}') ;;\n*) exit 9 ;;\nesac",
        )
    }

    #[compio::test]
    async fn backend_runner_catalog_shares_one_listing_across_callers() {
        let fixture = Fixture::new();
        let script = acp_fixture_script();
        let executable = fixture.executable(&format!(
            "if [ \"$3\" = models ]; then printf '%s\\n' listing >> calls; fi\n{script}"
        ));
        let backend = CatalogSource::new(Some(executable), Some(fixture.0.clone()));
        let other_location = backend.clone();
        let selection = model_ref("gemini-4-neon", Some("low"));
        assert!(matches!(
            backend.selection(&selection).await,
            Err(Error::CatalogUnavailable)
        ));
        assert!(!fixture.0.join("calls").exists());
        backend.discover().await.unwrap();
        let (first, second) = futures_util::join!(
            backend.selection(&selection),
            other_location.selection(&selection),
        );
        let first = first.unwrap();
        let second = second.unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(first.resolve(&selection).unwrap().slug, "gemini-4-neon-low");
        assert_eq!(
            fs::read_to_string(fixture.0.join("calls")).unwrap(),
            "listing\n"
        );
    }

    #[compio::test]
    async fn dropping_a_cold_catalog_reader_does_not_restart_backend_discovery() {
        let fixture = Fixture::new();
        let script = acp_fixture_script();
        let executable = fixture.executable(&format!(
            "if [ \"$3\" = models ]; then printf '%s\\n' listing >> calls; fi\n{script}"
        ));
        let backend = CatalogSource::new(Some(executable), Some(fixture.0.clone()));
        let calls = fixture.0.join("calls");
        let mut reader = Box::pin(backend.discover().fuse());
        let began = async {
            while !calls.exists() {
                crate::exec::yield_now().await;
            }
        };
        futures_util::select_biased! {
            result = reader => panic!("reader settled before the fixture started: {}", result.is_some()),
            result = crate::exec::timeout(Duration::from_secs(2), began).fuse() => result.unwrap(),
        }
        drop(reader);
        assert!(backend.discover().await.is_some());
        assert_eq!(fs::read_to_string(calls).unwrap(), "listing\n");
        assert_eq!(
            fs::read_to_string(fixture.0.join("launches")).unwrap(),
            "launched\n"
        );
    }

    #[compio::test]
    async fn verified_catalog_read_keeps_the_private_execution_link_until_observed_loss() {
        let fixture = Fixture::new();
        let script = acp_fixture_script();
        let executable = fixture.executable(&format!(
            "if [ \"$3\" = models ] && [ -f signed-out ]; then printf '%s\\n' 'You are not logged into Antigravity.' >&2; exit 1; fi\n{script}"
        ));
        let backend = CatalogSource::new(Some(executable), Some(fixture.0.clone()));
        let first = backend.connect().await.unwrap();
        let second = backend.connect().await.unwrap();
        assert!(Arc::ptr_eq(&first.link, &second.link));

        let marker = fixture.0.join("signed-out");
        fs::write(&marker, "").unwrap();
        let lost = backend.connect().await;
        assert_eq!(lost.err(), Some(Error::AuthenticationRequired));
        assert!(backend.discover().await.is_none());
        fs::remove_file(marker).unwrap();
        let reconnected = backend.connect().await.unwrap();
        assert!(!Arc::ptr_eq(&first.link, &reconnected.link));
    }

    #[compio::test]
    async fn connection_requires_a_reported_subscription_after_catalog() {
        let fixture = Fixture::new();
        let script = acp_fixture_script();
        for (tier, expected) in [
            ("g1-pro-tier", Ok(2)),
            ("g1-ultra-tier", Ok(2)),
            ("free-tier", Err(Error::SubscriptionRequired)),
            ("standard-tier", Err(Error::SubscriptionRequired)),
            ("future-paid-tier", Err(Error::SubscriptionRequired)),
        ] {
            let executable = fixture.executable(&script.replace("g1-pro-tier", tier));
            assert_eq!(
                ambient_connection(&executable, &fixture.0)
                    .await
                    .map(|catalog| catalog.models.len()),
                expected,
                "{tier}"
            );
            assert!(!fixture.0.join("instructions").exists());
        }
        let executable = fixture.executable(&script.replace("\"tier\":true", "\"tier\":false"));
        assert_eq!(
            ambient_connection(&executable, &fixture.0).await,
            Err(Error::SubscriptionRequired)
        );
        let executable = fixture.executable(&script.replace("\"id\":\"g1-pro-tier\",", ""));
        assert_eq!(
            ambient_connection(&executable, &fixture.0).await,
            Err(Error::SubscriptionRequired)
        );
    }

    #[compio::test]
    async fn catalog_accepts_tab_rows_and_official_progress_only() {
        let fixture = Fixture::new();
        let executable = fixture.executable(
            "printf 'fixture-high\\tFixture High\\nfixture-low\\tFixture Low\\n'; printf 'Fetching available models...\\n' >&2",
        );
        let catalog = ambient_models(&executable, &fixture.0).await.unwrap();
        assert_eq!(
            catalog.models,
            [
                CatalogModel {
                    slug: "fixture-high".into(),
                    label: "Fixture High".into()
                },
                CatalogModel {
                    slug: "fixture-low".into(),
                    label: "Fixture Low".into()
                },
            ]
        );
        let executable = fixture.executable("printf 'fixture-high\\tFixture High\\n'; printf 'Fetching available models...\\nWarning: denied\\n' >&2");
        assert_eq!(
            ambient_models(&executable, &fixture.0).await,
            Err(Error::CatalogUnavailable)
        );
        let executable = fixture.executable("printf 'fixture-high\\tFixture High\\n'; printf 'Fetching available models...\\n' >&2; exit 1");
        assert_eq!(
            ambient_models(&executable, &fixture.0).await,
            Err(Error::CatalogUnavailable)
        );
    }

    #[compio::test]
    async fn catalog_overrides_gemini_provider_without_a_key_or_persistent_changes() {
        let fixture = Fixture::new();
        fs::write(
            fixture.0.join("settings.json"),
            r#"{"modelProvider":"gemini"}"#,
        )
        .unwrap();
        let executable = fixture.executable(
            r#"
[ -z "${GEMINI_API_KEY+x}" ] || exit 8
if [ "$#" -ne 3 ] || [ "$1" != --settings ] || [ "$2" != '{"modelProvider":""}' ] || [ "$3" != models ]; then
  printf '%s\n' 'modelProvider is set to "gemini" but GEMINI_API_KEY is not set' >&2
  exit 1
fi
printf '%s\n' 'account-model    Account Model'
"#,
        );
        let catalog = ambient_models(&executable, &fixture.0).await.unwrap();
        assert_eq!(
            catalog.models,
            [CatalogModel {
                slug: "account-model".into(),
                label: "Account Model".into()
            }]
        );
        assert_eq!(
            fs::read_to_string(fixture.0.join("settings.json")).unwrap(),
            r#"{"modelProvider":"gemini"}"#
        );
    }

    #[compio::test]
    async fn catalog_reports_known_sign_in_diagnostic_without_exposing_stderr() {
        let fixture = Fixture::new();
        for script in [
            "printf '%s\\n' 'Please sign in to view available models. Launch the CLI without arguments to sign in.' >&2; exit 1",
            "printf '%s\\n' 'You are not logged into Antigravity.'; exit 1",
        ] {
            let executable = fixture.executable(script);
            assert_eq!(
                ambient_models(&executable, &fixture.0).await,
                Err(Error::AuthenticationRequired)
            );
        }
        let executable =
            fixture.executable("printf '%s\\n' 'fixture secret diagnostic' >&2; exit 1");
        assert_eq!(
            ambient_models(&executable, &fixture.0).await,
            Err(Error::CatalogUnavailable)
        );
    }

    #[test]
    fn catalog_distinguishes_a_successful_empty_list_from_invalid_rows() {
        assert_eq!(parse_catalog(b"\r\n  \n").unwrap().models, []);
        for stdout in [
            b"{\"models\":[]}".as_slice(),
            b"fixture Model",
            b"fixture    Model\nPlease sign in\n",
            b"fixture    First label\nfixture    Second label\n",
            b"--flag    Model\n",
            b"fixture    Label\x1b[0m\n",
            b"fixture    \xff\n",
            b"fixture\t\n",
            b"fixture\tModel\tExtra\n",
        ] {
            assert_eq!(parse_catalog(stdout), Err(Error::InvalidCatalog));
        }
    }

    #[compio::test]
    async fn catalog_rejects_relative_paths_and_unconfirmed_process_results() {
        let fixture = Fixture::new();
        let executable = fixture.executable("printf '%s\\n' 'fixture    Model'; exit 1");
        assert_eq!(
            ambient_models(Path::new("agy"), &fixture.0).await,
            Err(Error::InvalidCatalogLocation)
        );
        assert_eq!(
            ambient_models(&executable, Path::new(".")).await,
            Err(Error::InvalidCatalogLocation)
        );
        assert_eq!(
            ambient_models(&executable, &fixture.0).await,
            Err(Error::CatalogUnavailable)
        );
        let executable = fixture.executable(
            "printf '%s\\n' 'fixture    Model'; printf '%s\\n' 'Authentication required' >&2",
        );
        assert_eq!(
            ambient_models(&executable, &fixture.0).await,
            Err(Error::CatalogUnavailable)
        );
    }

    #[compio::test]
    async fn missing_official_binding_is_unavailable_without_dispatch() {
        assert_eq!(
            advise(&binding("personal-a", 3), "Describe a harmless color.").await,
            Err(Error::Unavailable)
        );
    }

    #[compio::test]
    async fn actual_runner_uses_exact_one_shot_argv_for_the_verified_profile() {
        let fixture = Fixture::new();
        let executable = fixture.executable(
            r#"
[ "$#" -eq 10 ] &&
[ "$1" = "--mode" ] && [ "$2" = "plan" ] &&
[ "$3" = "--sandbox" ] && [ "$4" = "--disable-slash-commands" ] &&
[ "$5" = "--output-format" ] && [ "$6" = "json" ] &&
[ "$7" = "--print-timeout" ] && [ "$8" = "60s" ] &&
[ "$9" = "-p" ] && [ "${10}" = "Describe a color; without tools." ] || exit 9
printf '%s\n' '{"status":"SUCCESS","response":"Blue."}'
"#,
        );
        let selected = binding("personal-a", 3);
        let output = run(
            &selected,
            "  Describe a color; without tools.  ",
            |request| {
                assert_eq!(*request, selected);
                Ok(fixture.verified(selected.clone(), executable))
            },
        )
        .await;
        assert_eq!(output, Ok("Blue.".into()));
    }

    #[compio::test]
    async fn mismatched_profile_generation_auth_and_confinement_prevent_dispatch() {
        let fixture = Fixture::new();
        let sentinel = fixture.0.join("executed");
        let executable = fixture.executable("printf '%s' execution > executed");
        let selected = binding("personal-a", 3);
        for (profile, generation, authenticated, confined, expected) in [
            ("personal-b", 3, true, true, Error::ProfileMismatch),
            ("personal-a", 2, true, true, Error::ProfileMismatch),
            ("personal-a", 3, false, true, Error::AuthenticationRequired),
            ("personal-a", 3, true, false, Error::ConfinementUnavailable),
        ] {
            let mut receipt = fixture.verified(binding(profile, generation), executable.clone());
            receipt.authenticated = authenticated;
            receipt.confined = confined;
            let actual = run(&selected, "Describe a harmless color.", |_| Ok(receipt)).await;
            assert_eq!(actual, Err(expected));
        }
        assert_eq!(
            run(&selected, " /model", |_| panic!(
                "slash command must not resolve"
            ))
            .await,
            Err(Error::InvalidPrompt)
        );
        assert!(!sentinel.exists());
    }

    #[compio::test]
    async fn process_exit_zero_with_tool_denial_is_unconfirmed() {
        let fixture = Fixture::new();
        let executable = fixture.executable(
            r#"printf '%s\n' '{"status":"SUCCESS","response":"Partial answer."}'
printf '%s\n' 'Permission denied for fixture action.' >&2"#,
        );
        let selected = binding("personal-a", 3);
        let output = run(&selected, "Describe a harmless color.", |_| {
            Ok(fixture.verified(selected.clone(), executable))
        })
        .await;
        assert_eq!(output, Err(Error::Unconfirmed));
    }

    #[compio::test]
    async fn bounded_stream_rejects_excess_output_and_preserves_exact_maximum() {
        assert_eq!(
            read_bounded(futures_util::io::repeat(b'x')).await,
            Err(Error::OutputLimit)
        );
        let exact = futures_util::io::repeat(b'x').take(MAX_STREAM_BYTES);
        assert_eq!(
            read_bounded(exact).await.unwrap().len() as u64,
            MAX_STREAM_BYTES
        );
    }

    #[compio::test]
    async fn cancellation_reaps_the_active_cli_process() {
        const WAIT: Duration = Duration::from_secs(3);
        let fixture = Fixture::new();
        let executable =
            fixture.executable(r#"printf '%s\n' "$$" > child-pid; while :; do :; done"#);
        let receipt = fixture.verified(binding("personal-a", 3), executable);
        let mut task = crate::exec::spawn(async move {
            run(
                &binding("personal-a", 3),
                "Describe a harmless color.",
                |_| Ok(receipt),
            )
            .await
        });
        let pid = crate::exec::timeout(WAIT, async {
            loop {
                if let Some(pid) = fs::read_to_string(fixture.0.join("child-pid"))
                    .ok()
                    .and_then(|id| id.trim().parse::<libc::pid_t>().ok())
                    .filter(|id| *id > 1)
                {
                    break pid;
                }
                crate::exec::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        let pid = pid.expect("fixture CLI did not start");
        let gone = crate::exec::timeout(WAIT, async {
            loop {
                // Signal zero observes only the private fixture process.
                if unsafe { libc::kill(pid, 0) } != 0
                    && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
                {
                    return;
                }
                crate::exec::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        if gone.is_err() {
            // Clean up the controlled fixture even if the cancellation assertion fails.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        assert!(gone.is_ok(), "the cancelled fixture CLI remained active");
    }

    #[test]
    fn requires_terminal_success_and_nonempty_response() {
        for state in [
            "ERROR",
            "CANCELED",
            "INTERRUPTED",
            "INVALID",
            "WAITING",
            "RUNNING",
        ] {
            assert_eq!(
                response(
                    true,
                    format!(r#"{{"status":"{state}","response":"Partial"}}"#).as_bytes(),
                    b""
                ),
                Err(Error::Unsuccessful),
            );
        }
        assert_eq!(
            response(false, br#"{"status":"SUCCESS","response":"Blue."}"#, b""),
            Err(Error::Unsuccessful),
        );
        assert_eq!(
            response(true, br#"{"status":"SUCCESS","response":" "}"#, b""),
            Err(Error::InvalidResponse),
        );
        assert_eq!(
            response(
                true,
                br#"{"status":"ERROR","status":"SUCCESS","response":"Blue."}"#,
                b""
            ),
            Err(Error::InvalidResponse),
        );
    }

    #[compio::test]
    async fn output_timeout_kills_forked_descendant_process_group() {
        let fixture = Fixture::new();
        let pid_file = fixture.0.join("descendant-pid");
        let executable = fixture.executable(&format!(
            "sleep 30 >/dev/null 2>&1 &\nprintf '%s\\n' \"$!\" > \"{}\"\nwait",
            pid_file.display()
        ));
        let mut command = Command::new(&executable);
        command.current_dir(&fixture.0).env_clear();
        let result = output(&mut command, Duration::from_millis(400)).await;
        assert_eq!(result, Err(Error::TimedOut));
        let descendant: u32 = fs::read_to_string(&pid_file)
            .expect("descendant pid file must exist")
            .trim()
            .parse()
            .expect("valid descendant pid");
        let gone = crate::exec::timeout(Duration::from_secs(3), async {
            while crate::platform::process::is_alive(descendant).unwrap_or(false) {
                crate::exec::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        if gone.is_err() {
            unsafe {
                libc::kill(descendant as libc::pid_t, libc::SIGKILL);
            }
        }
        assert!(
            gone.is_ok(),
            "forked descendant remained alive after timeout"
        );
    }
}
