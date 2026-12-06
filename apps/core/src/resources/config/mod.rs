use std::{
    collections::BTreeMap,
    fmt,
    path::{Path, PathBuf},
};
use ycoding_schema::{JsonValue, config::Diagnostic};

mod account_connectors;
mod autonomy;
pub mod capabilities;
mod coordination;
mod native_dots;
mod operations;
mod roots;
pub mod standalone;
mod validation;
mod variable;
pub use operations::{
    Endpoint, EndpointApi, EndpointModel, Mutation, MutationPolicy, ProviderConfiguration, Scope,
    Target, WriteError, native_package_declaration,
};
pub use roots::Roots;

pub const DEFAULT_MODEL_CONTEXT_WINDOW_TOKENS: i64 = 500_000;

#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    Document {
        path: Option<PathBuf>,
        info: JsonValue,
    },
    Directory(PathBuf),
    File(PathBuf),
    AgentsDirectory(PathBuf),
    ClaudeDirectory(PathBuf),
}

#[derive(Clone, Debug)]
pub struct LoadOptions {
    pub directory: PathBuf,
    pub roots: Roots,
    pub project: bool,
    pub file: Option<PathBuf>,
    pub content: Option<String>,
    pub env: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
pub struct Configuration {
    pub event_source: crate::event_feed::EventSource,
    pub entries: Vec<Entry>,
    pub diagnostics: Vec<Diagnostic>,
    pub capabilities: capabilities::ConfigCapabilities,
    options: LoadOptions,
    sources: Vec<Source>,
    mutation_policy: Option<MutationPolicy>,
}

#[derive(Clone, PartialEq)]
pub struct Source {
    pub origin: String,
    pub info: JsonValue,
}
impl fmt::Debug for Source {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Configuration.Source([redacted])")
    }
}

impl Configuration {
    pub fn load(options: LoadOptions) -> Result<Self, Error> {
        Self::load_with_sources(options, Vec::new())
    }
    pub fn load_with_sources(
        mut options: LoadOptions,
        sources: Vec<Source>,
    ) -> Result<Self, Error> {
        options.directory = roots::absolute(&options.directory)?;
        if let Some(file) = &options.file {
            options.file = Some(roots::absolute(file)?);
        }
        let (entries, diagnostics, capabilities) = discover(&options, &sources)?;
        Ok(Self {
            entries,
            event_source: Default::default(),
            diagnostics,
            capabilities,
            options,
            sources,
            mutation_policy: None,
        })
    }
    pub fn reload(&mut self) -> Result<(), Error> {
        self.reload_with_sources(self.sources.clone())
    }
    pub fn reload_with_sources(&mut self, sources: Vec<Source>) -> Result<(), Error> {
        let (entries, diagnostics, capabilities) = discover(&self.options, &sources)?;
        self.entries = entries;
        self.diagnostics = diagnostics;
        self.capabilities = capabilities;
        self.sources = sources;
        if self
            .event_source
            .emit(crate::event_feed::Data::ConfigUpdated(Box::new(
                ycoding_schema::config::Empty,
            )))
            .is_err()
        {
            eprintln!("Config event publication failed");
        }
        Ok(())
    }
    pub fn snapshot(&self) -> Result<Self, Error> {
        Self::load_with_sources(self.options.clone(), self.sources.clone())
    }
    pub fn values<'a>(&'a self, key: &'a str) -> impl DoubleEndedIterator<Item = &'a JsonValue> {
        self.entries.iter().filter_map(move |entry| match entry {
            Entry::Document {
                info: JsonValue::Object(info),
                ..
            } => info.get(&key.into()),
            _ => None,
        })
    }
    pub fn latest<'a>(&'a self, key: &'a str) -> Option<&'a JsonValue> {
        self.values(key).next_back()
    }
    pub fn roots(&self) -> &Roots {
        &self.options.roots
    }
    pub fn stall_timeout_seconds(&self) -> u64 {
        self.values("goal")
            .filter_map(|value| match value {
                JsonValue::Object(value) => match value.get(&"stall_timeout_seconds".into()) {
                    Some(JsonValue::Number(value)) => Some(*value),
                    _ => None,
                },
                _ => None,
            })
            .next_back()
            .map_or(600, |value| value as u64)
    }
    pub fn antigravity_route(&self) -> crate::tools::builtin::antigravity::Route {
        self.values("providers")
            .filter_map(|value| match value {
                JsonValue::Object(providers) => match providers.get(&"antigravity".into()) {
                    Some(JsonValue::Object(provider)) => match provider.get(&"route".into()) {
                        Some(JsonValue::String(route)) => route
                            .as_str()
                            .and_then(crate::tools::builtin::antigravity::Route::parse),
                        _ => None,
                    },
                    _ => None,
                },
                _ => None,
            })
            .next_back()
            .unwrap_or_default()
    }
    pub fn anthropic_route(&self) -> crate::resources::auth::claude::Route {
        self.values("providers")
            .filter_map(|value| match value {
                JsonValue::Object(providers) => match providers.get(&"anthropic".into()) {
                    Some(JsonValue::Object(provider)) => match provider.get(&"route".into()) {
                        Some(JsonValue::String(route)) => route
                            .as_str()
                            .and_then(crate::resources::auth::claude::Route::parse),
                        _ => None,
                    },
                    _ => None,
                },
                _ => None,
            })
            .next_back()
            .unwrap_or_default()
    }
    pub fn model_context_window_tokens(&self) -> i64 {
        self.entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Document { path, info }
                    if path.as_ref().is_none_or(|path| {
                        self.options.file.as_ref() == Some(path)
                            || path.starts_with(&self.options.roots.config)
                    }) =>
                {
                    match info {
                        JsonValue::Object(info) => {
                            match info.get(&"model_context_window_tokens".into()) {
                                Some(JsonValue::Number(value)) => Some(*value as i64),
                                _ => None,
                            }
                        }
                        _ => None,
                    }
                }
                _ => None,
            })
            .next_back()
            .unwrap_or(DEFAULT_MODEL_CONTEXT_WINDOW_TOKENS)
    }
}

#[derive(Clone, Copy)]
pub enum ParseSource<'a> {
    Path(&'a Path),
    Virtual {
        source: &'a str,
        directory: &'a Path,
    },
}

#[derive(Clone, Copy)]
pub enum MissingFile {
    Error,
    Empty,
}

#[derive(Debug)]
pub struct Error {
    path: Option<PathBuf>,
    virtual_source: Option<String>,
    message: String,
    cause: Option<std::io::Error>,
}
impl Error {
    pub fn source_path(&self) -> Option<&Path> {
        self.path.as_deref()
    }
    pub fn source_name(&self) -> Option<&str> {
        self.virtual_source
            .as_deref()
            .or_else(|| self.path.as_deref().and_then(Path::to_str))
    }
}
impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}
impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.cause
            .as_ref()
            .map(|error| error as &dyn std::error::Error)
    }
}

pub fn substitute(
    text: &str,
    source: ParseSource<'_>,
    home: &Path,
    env: &BTreeMap<String, String>,
    missing: MissingFile,
) -> Result<String, Error> {
    variable::substitute(text, source, home, env, missing, None)
}

pub struct DecodedDocument {
    pub info: Option<JsonValue>,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn decode_document(text: &str, target: &str) -> DecodedDocument {
    match ycoding_jsonc::parse(text) {
        Ok(input) => validation::recover(input, target),
        Err(message) => DecodedDocument {
            info: None,
            diagnostics: vec![validation::diagnostic(
                target,
                None,
                "invalid-json",
                &message,
                false,
            )],
        },
    }
}

fn discover(
    options: &LoadOptions,
    sources: &[Source],
) -> Result<
    (
        Vec<Entry>,
        Vec<Diagnostic>,
        capabilities::ConfigCapabilities,
    ),
    Error,
> {
    options.roots.validate()?;
    options.roots.check(&options.directory)?;
    if let Some(file) = &options.file {
        options.roots.check(file)?;
    }
    let mut discovered = Vec::new();
    if options.project && options.directory != roots::absolute(&options.roots.config)? {
        let mut current = options.directory.clone();
        loop {
            for target in [
                ".ycoding",
                ".claude",
                ".agents",
                "ycoding.jsonc",
                "ycoding.json",
            ] {
                let path = current.join(target);
                options.roots.check(&path)?;
                if path
                    .try_exists()
                    .map_err(|cause| roots::io_error(&path, cause))?
                {
                    discovered.push(path);
                }
            }
            if options.roots.discovery_boundary() == Some(current.as_path()) {
                break;
            }
            let Some(parent) = current.parent() else {
                break;
            };
            current = parent.into();
        }
    }
    let mut entries = Vec::new();
    let mut diagnostics = Vec::new();
    for (name, claude) in [(".claude", true), (".agents", false)] {
        let global = roots::absolute(&options.roots.home.join(name))?;
        options.roots.check(&global)?;
        if global.is_dir() {
            entries.push(if claude {
                Entry::ClaudeDirectory(global)
            } else {
                Entry::AgentsDirectory(global)
            });
        }
        entries.extend(
            discovered
                .iter()
                .filter(|path| path.file_name().is_some_and(|item| item == name))
                .cloned()
                .map(|path| {
                    if claude {
                        Entry::ClaudeDirectory(path)
                    } else {
                        Entry::AgentsDirectory(path)
                    }
                }),
        );
    }
    load_directory(
        &options.roots.config,
        options,
        &mut entries,
        &mut diagnostics,
    )?;
    let nested_global = options.roots.config.join(".ycoding");
    options.roots.check(&nested_global)?;
    if nested_global.is_dir() {
        load_directory(&nested_global, options, &mut entries, &mut diagnostics)?;
    }
    if let Some(file) = &options.file {
        load_file(file, options, &mut entries, &mut diagnostics)?;
        entries.push(Entry::File(file.clone()));
    }
    for file in discovered.iter().rev().filter(|path| {
        path.file_name()
            .is_some_and(|name| name == "ycoding.json" || name == "ycoding.jsonc")
    }) {
        load_file(file, options, &mut entries, &mut diagnostics)?;
        entries.push(Entry::File(file.clone()));
    }
    for directory in discovered
        .iter()
        .rev()
        .filter(|path| path.file_name().is_some_and(|name| name == ".ycoding"))
    {
        load_directory(directory, options, &mut entries, &mut diagnostics)?;
    }
    for source in sources {
        let text = variable::substitute(
            &ycoding_schema::stringify_json(&source.info),
            ParseSource::Virtual {
                source: &source.origin,
                directory: &options.directory,
            },
            &options.roots.os_home,
            &options.env,
            MissingFile::Error,
            Some(&options.roots),
        )?;
        let decoded = decode_document(&text, &source.origin);
        diagnostics.extend(decoded.diagnostics);
        if let Some(info) = decoded.info {
            entries.push(Entry::Document { path: None, info });
        }
    }
    if let Some(content) = options
        .content
        .as_ref()
        .filter(|content| !content.is_empty())
    {
        let text = variable::substitute(
            content,
            ParseSource::Virtual {
                source: "YCODING_CONFIG_CONTENT",
                directory: &options.directory,
            },
            &options.roots.os_home,
            &options.env,
            MissingFile::Error,
            Some(&options.roots),
        )?;
        let decoded = decode_document(&text, "YCODING_CONFIG_CONTENT");
        diagnostics.extend(decoded.diagnostics);
        if let Some(info) = decoded.info {
            entries.push(Entry::Document { path: None, info });
        }
    }
    let capabilities = capabilities::ConfigCapabilities::resolve(&entries);
    if capabilities.home_roots == Some(false) {
        let home = roots::absolute(&options.roots.home)?;
        entries.retain(|entry| match entry {
            Entry::ClaudeDirectory(path) => *path != home.join(".claude"),
            Entry::AgentsDirectory(path) => *path != home.join(".agents"),
            _ => true,
        });
    }
    Ok((entries, diagnostics, capabilities))
}

fn load_directory(
    directory: &Path,
    options: &LoadOptions,
    entries: &mut Vec<Entry>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<(), Error> {
    for name in ["ycoding.json", "ycoding.jsonc"] {
        load_file(&directory.join(name), options, entries, diagnostics)?;
    }
    entries.push(Entry::Directory(directory.into()));
    Ok(())
}

fn load_file(
    path: &Path,
    options: &LoadOptions,
    entries: &mut Vec<Entry>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<(), Error> {
    options.roots.check(path)?;
    let text = match read_text(path) {
        Ok(text) if text.is_empty() => return Ok(()),
        Ok(text) => text,
        Err(cause)
            if matches!(
                cause.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
            ) =>
        {
            return Ok(());
        }
        Err(cause) => return Err(roots::io_error(path, cause)),
    };
    let decoded = decode_file(path, options, &text)?;
    diagnostics.extend(decoded.diagnostics);
    if let Some(info) = decoded.info {
        entries.push(Entry::Document {
            path: Some(path.into()),
            info,
        });
    }
    Ok(())
}

fn decode_file(path: &Path, options: &LoadOptions, text: &str) -> Result<DecodedDocument, Error> {
    let text = variable::substitute(
        text,
        ParseSource::Path(path),
        &options.roots.os_home,
        &options.env,
        MissingFile::Error,
        Some(&options.roots),
    )?;
    let target = path.to_str().ok_or_else(|| Error {
        path: Some(path.into()),
        virtual_source: None,
        message: "Configuration source path is not valid Unicode".into(),
        cause: None,
    })?;
    Ok(decode_document(&text, target))
}

fn read_text(path: &Path) -> std::io::Result<String> {
    let bytes = std::fs::read(path)?;
    Ok(
        String::from_utf8_lossy(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes))
            .into_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::{Configuration, LoadOptions, Roots, Source};
    use crate::tools::builtin::antigravity::Route;
    use std::{
        collections::BTreeMap,
        fs,
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
    };
    use ycoding_schema::parse_json;

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "ycoding-config-route-{}-{sequence}",
                std::process::id()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path.canonicalize().unwrap())
        }

        fn load(&self, documents: &[&str]) -> Configuration {
            let sources = documents
                .iter()
                .enumerate()
                .map(|(index, text)| Source {
                    origin: format!("layer-{index}"),
                    info: parse_json(text).unwrap(),
                })
                .collect();
            Configuration::load_with_sources(
                LoadOptions {
                    directory: self.0.clone(),
                    roots: Roots::development(&self.0).unwrap(),
                    project: false,
                    file: None,
                    content: None,
                    env: BTreeMap::new(),
                },
                sources,
            )
            .unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn antigravity_route_defaults_to_acp_and_follows_last_wins_precedence() {
        let fixture = Fixture::new();

        let empty = fixture.load(&[]);
        assert!(empty.diagnostics.is_empty());
        assert_eq!(empty.antigravity_route(), Route::Acp);

        let headless = fixture.load(&[r#"{"providers":{"antigravity":{"route":"headless"}}}"#]);
        assert!(headless.diagnostics.is_empty());
        assert_eq!(headless.antigravity_route(), Route::Headless);

        let oauth = fixture.load(&[r#"{"providers":{"antigravity":{"route":"oauth"}}}"#]);
        assert!(oauth.diagnostics.is_empty());
        assert_eq!(oauth.antigravity_route(), Route::OAuth);

        let headless_overrides_oauth = fixture.load(&[
            r#"{"providers":{"antigravity":{"route":"oauth"}}}"#,
            r#"{"providers":{"antigravity":{"route":"headless"}}}"#,
        ]);
        assert!(headless_overrides_oauth.diagnostics.is_empty());
        assert_eq!(
            headless_overrides_oauth.antigravity_route(),
            Route::Headless
        );

        let acp_overrides_headless = fixture.load(&[
            r#"{"providers":{"antigravity":{"route":"headless"}}}"#,
            r#"{"providers":{"antigravity":{"route":"acp"}}}"#,
        ]);
        assert!(acp_overrides_headless.diagnostics.is_empty());
        assert_eq!(acp_overrides_headless.antigravity_route(), Route::Acp);

        let layered_oauth = fixture.load(&[
            r#"{"providers":{"antigravity":{"route":"acp"}}}"#,
            r#"{"providers":{"antigravity":{"route":"headless"}}}"#,
            r#"{"providers":{"antigravity":{"route":"oauth"}}}"#,
            r#"{"providers":{"antigravity":{"name":"Antigravity"}}}"#,
        ]);
        assert!(layered_oauth.diagnostics.is_empty());
        assert_eq!(layered_oauth.antigravity_route(), Route::OAuth);

        let layered_headless = fixture.load(&[
            r#"{"providers":{"antigravity":{"route":"oauth"}}}"#,
            r#"{"providers":{"antigravity":{"route":"acp"}}}"#,
            r#"{"providers":{"antigravity":{"route":"headless"}}}"#,
            r#"{"providers":{"antigravity":{"name":"Antigravity"}}}"#,
        ]);
        assert!(layered_headless.diagnostics.is_empty());
        assert_eq!(layered_headless.antigravity_route(), Route::Headless);
    }

    #[test]
    fn anthropic_route_defaults_to_oauth_and_follows_last_wins_precedence() {
        use crate::resources::auth::claude::Route as AnthropicRoute;

        let fixture = Fixture::new();

        let empty = fixture.load(&[]);
        assert!(empty.diagnostics.is_empty());
        assert_eq!(empty.anthropic_route(), AnthropicRoute::OAuth);

        let acp = fixture.load(&[r#"{"providers":{"anthropic":{"route":"acp"}}}"#]);
        assert!(acp.diagnostics.is_empty());
        assert_eq!(acp.anthropic_route(), AnthropicRoute::Acp);

        let oauth_overrides_acp = fixture.load(&[
            r#"{"providers":{"anthropic":{"route":"acp"}}}"#,
            r#"{"providers":{"anthropic":{"route":"oauth"}}}"#,
        ]);
        assert!(oauth_overrides_acp.diagnostics.is_empty());
        assert_eq!(oauth_overrides_acp.anthropic_route(), AnthropicRoute::OAuth);

        let layered = fixture.load(&[
            r#"{"providers":{"anthropic":{"route":"oauth"}}}"#,
            r#"{"providers":{"anthropic":{"route":"acp"}}}"#,
            r#"{"providers":{"anthropic":{"name":"Anthropic"}}}"#,
        ]);
        assert!(layered.diagnostics.is_empty());
        assert_eq!(layered.anthropic_route(), AnthropicRoute::Acp);
    }
}
