use super::Error;
use std::{
    collections::BTreeMap,
    fs,
    io::{self, ErrorKind, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const BETA_NAMESPACE: &str = "ycoding-beta";

fn seed(path: &Path, content: &[u8]) -> Result<(), Error> {
    seed_if_missing(path, content).map_err(|cause| io_error(path, cause))
}

fn seed_if_missing(path: &Path, content: &[u8]) -> io::Result<()> {
    if existing_file(path)? {
        return Ok(());
    }
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let (temporary, mut file) = loop {
        let temporary = path.with_file_name(format!(
            ".seed-{}-{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        match fs::File::create_new(&temporary) {
            Ok(file) => break (temporary, file),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };
    let published = (|| {
        file.write_all(content)?;
        file.sync_all()?;
        drop(file);
        // Publish complete contents without replacing a file created concurrently.
        match fs::hard_link(&temporary, path) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists && existing_file(path)? => {
                Ok(())
            }
            result => result,
        }
    })();
    let cleanup = fs::remove_file(&temporary);
    published?;
    cleanup
}

fn existing_file(path: &Path) -> io::Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_symlink() => fs::metadata(path)?,
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    if !metadata.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "required configuration resource must be a regular file",
        ));
    }
    Ok(true)
}

#[derive(Clone, Debug)]
pub struct Roots {
    pub home: PathBuf,
    pub os_home: PathBuf,
    pub data: PathBuf,
    pub cache: PathBuf,
    pub config: PathBuf,
    pub state: PathBuf,
    pub tmp: PathBuf,
    pub bin: PathBuf,
    pub log: PathBuf,
    pub repos: PathBuf,
    development_root: Option<PathBuf>,
}

impl Roots {
    pub fn is_global_root(&self, path: &Path) -> Result<bool, Error> {
        self.contains_roots(
            path,
            &[
                &self.config,
                &self.data,
                &self.cache,
                &self.state,
                &self.log,
                &self.repos,
                &self.bin,
            ],
        )
    }

    pub fn contains_runtime_data(&self, path: &Path) -> Result<bool, Error> {
        self.contains_roots(
            path,
            &[
                &self.data,
                &self.cache,
                &self.state,
                &self.log,
                &self.repos,
                &self.bin,
            ],
        )
    }

    fn contains_roots(&self, path: &Path, roots: &[&PathBuf]) -> Result<bool, Error> {
        let path = absolute(path)?;
        let canonical = canonical_existing(&path).ok();
        for root in roots {
            let root = absolute(root)?;
            if root.starts_with(&path)
                || canonical.as_ref().is_some_and(|path| {
                    canonical_existing(&root).is_ok_and(|root| root.starts_with(path))
                })
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn runtime(
        home: &Path,
        temp: &Path,
        env: &BTreeMap<String, String>,
    ) -> Result<Self, Error> {
        let home = absolute(home)?;
        let data = xdg(env, "XDG_DATA_HOME", home.join(".ycoding/data"));
        let cache = xdg(env, "XDG_CACHE_HOME", home.join(".ycoding/cache"));
        let config = match env.get("YCODING_CONFIG_DIR") {
            Some(config) => PathBuf::from(config),
            None => xdg(env, "XDG_CONFIG_HOME", home.join(".ycoding/config")),
        };
        Ok(Self {
            os_home: home.clone(),
            home: match env.get("YCODING_TEST_HOME") {
                Some(home) => PathBuf::from(home),
                None => home.clone(),
            },
            log: data.join("log"),
            repos: data.join("repos"),
            bin: cache.join("bin"),
            data,
            cache,
            config,
            state: xdg(env, "XDG_STATE_HOME", home.join(".ycoding/state")),
            tmp: absolute(temp)?.join("ycoding"),
            development_root: None,
        })
    }

    pub fn apply_channel(&mut self, channel: &str, env: &BTreeMap<String, String>) {
        if channel != "beta" {
            return;
        }
        let beta = self.os_home.join(".ycoding/beta");
        let select = |path: &mut PathBuf, key: &str, kind: &str| {
            if xdg_override(env, key) {
                path.set_file_name(BETA_NAMESPACE);
            } else {
                *path = beta.join(kind);
            }
        };
        select(&mut self.data, "XDG_DATA_HOME", "data");
        select(&mut self.cache, "XDG_CACHE_HOME", "cache");
        select(&mut self.state, "XDG_STATE_HOME", "state");
        if !env.contains_key("YCODING_CONFIG_DIR") {
            select(&mut self.config, "XDG_CONFIG_HOME", "config");
        }
        self.tmp.set_file_name(BETA_NAMESPACE);
        self.log = self.data.join("log");
        self.repos = self.data.join("repos");
        self.bin = self.cache.join("bin");
    }

    pub fn migrate_legacy(
        &self,
        channel: &str,
        env: &BTreeMap<String, String>,
    ) -> Result<(), Error> {
        let suffix = if channel == "beta" { "-beta" } else { "" };
        let config_overridden =
            env.contains_key("YCODING_CONFIG_DIR") || xdg_override(env, "XDG_CONFIG_HOME");
        let mut moves = Vec::new();
        for (relative, target, overridden) in [
            (
                ".local/share/ycoding",
                &self.data,
                xdg_override(env, "XDG_DATA_HOME"),
            ),
            (
                ".local/state/ycoding",
                &self.state,
                xdg_override(env, "XDG_STATE_HOME"),
            ),
            (".config/ycoding", &self.config, config_overridden),
            (
                ".cache/ycoding",
                &self.cache,
                xdg_override(env, "XDG_CACHE_HOME"),
            ),
        ] {
            let legacy = self.os_home.join(format!("{relative}{suffix}"));
            if !overridden && legacy != *target && owned_directory(&legacy)? {
                check_migration_path(&self.os_home, legacy.parent().unwrap())?;
                check_migration_path(&self.os_home, target)?;
                moves.push((legacy, target));
            }
        }
        let mut leases = Vec::new();
        for (legacy, target) in &moves {
            if *target == &self.data {
                hold_legacy_leases(legacy, |name| name.ends_with(".lock"), &mut leases)?;
            } else if *target == &self.state {
                hold_legacy_leases(
                    legacy,
                    |name| name.starts_with("service") && name.ends_with(".json.lock"),
                    &mut leases,
                )?;
            }
        }
        for (legacy, target) in moves {
            migrate_directory(&legacy, target).map_err(|cause| io_error(&legacy, cause))?;
        }
        Ok(())
    }

    pub fn development(root: &Path) -> Result<Self, Error> {
        let root = absolute(root)?;
        Ok(Self {
            home: root.clone(),
            os_home: root.clone(),
            data: root.join("data/ycoding"),
            cache: root.join("cache/ycoding"),
            config: root.join("config/ycoding"),
            state: root.join("state/ycoding"),
            tmp: root.join("ycoding"),
            bin: root.join("cache/ycoding/bin"),
            log: root.join("data/ycoding/log"),
            repos: root.join("data/ycoding/repos"),
            development_root: Some(root),
        })
    }

    pub fn initialize(&self) -> Result<(), Error> {
        self.validate()?;
        for path in [
            &self.data,
            &self.config,
            &self.cache,
            &self.state,
            &self.tmp,
            &self.bin,
            &self.repos,
        ] {
            fs::create_dir_all(path).map_err(|cause| io_error(path, cause))?;
        }
        match crate::observability::ensure_log_directory(&self.log) {
            Ok(()) => {}
            Err(cause) if cause.kind() == ErrorKind::InvalidData => {}
            Err(cause) => return Err(io_error(&self.log, cause)),
        }
        for name in [
            "agents",
            "commands",
            "guardrails",
            "plugins",
            "prompts",
            "skills",
        ] {
            let path = self.config.join(name);
            self.check(&path)?;
            fs::create_dir_all(&path).map_err(|cause| io_error(&path, cause))?;
        }
        seed(&self.config.join("ycoding.jsonc"), b"{}\n")?;
        for (name, content) in crate::process::guardrails::DEFAULT_RULES {
            seed(
                &self.config.join("guardrails").join(name),
                content.as_bytes(),
            )?;
        }
        self.seed_user_prompts()?;
        Ok(())
    }

    pub fn seed_user_prompts(&self) -> Result<(), Error> {
        self.prompt_layout(&self.config, true)
    }

    pub fn migrate_repository_prompts(&self, root: &Path) -> Result<(), Error> {
        self.check(root)?;
        if root.try_exists().map_err(|cause| io_error(root, cause))? {
            let repositories = self.config.join("repos");
            if !root.starts_with(&repositories)
                || !canonical_existing(root)?.starts_with(canonical_existing(&self.config)?)
            {
                return Err(io_error(
                    root,
                    io::Error::new(
                        ErrorKind::InvalidData,
                        "repository prompt root is outside the managed config directory",
                    ),
                ));
            }
            self.prompt_layout(root, false)?;
        }
        Ok(())
    }

    fn prompt_layout(&self, root: &Path, defaults: bool) -> Result<(), Error> {
        use crate::resources::agent::prompts::{ROLE_SEEDS, SEEDS};
        use crate::session::generate::SYSTEM_PROMPT_SEEDS;

        let marker = root.join(".canonical-prompt-layout-v1");
        let import = !existing_file(&marker).map_err(|cause| io_error(&marker, cause))?;
        if defaults {
            for (name, content) in SEEDS {
                self.seed_prompt(root, "prompts", name, content, None, defaults)?;
            }
        }
        let roles_marker = root.join(".canonical-agent-layout-v2");
        let import_roles =
            !existing_file(&roles_marker).map_err(|cause| io_error(&roles_marker, cause))?;
        for (name, content) in ROLE_SEEDS {
            let previous = root.join("agents/builtin").join(name);
            let misplaced = root.join("prompts").join(name);
            let target = root.join("agents").join(name);
            if (defaults || import_roles)
                && !existing_file(&target).map_err(|cause| io_error(&target, cause))?
            {
                let source = if import_roles && previous_role_source(&previous, name, !import)? {
                    Some((previous.as_path(), true))
                } else if import_roles && import {
                    Some((misplaced.as_path(), content.starts_with("---\n")))
                } else {
                    None
                };
                self.seed_prompt(root, "agents", name, content, source, defaults)?;
            }
            archive_prompt(root, &previous, "agents", name, true);
            archive_prompt(
                root,
                &misplaced,
                "agents",
                name,
                content.starts_with("---\n"),
            );
        }
        if import_roles {
            seed(&roles_marker, b"1\n")?;
        }
        let provider_marker = root.join(".lazy-provider-prompts-v1");
        let prune_stock = defaults
            && !existing_file(&provider_marker)
                .map_err(|cause| io_error(&provider_marker, cause))?;
        for (name, content) in SYSTEM_PROMPT_SEEDS {
            let legacy = root.join("prompts").join(legacy_provider_name(name));
            if *name == "base.md" && (defaults || import) {
                self.seed_prompt(
                    root,
                    "prompts",
                    name,
                    content,
                    import.then_some((legacy.as_path(), false)),
                    defaults,
                )?;
            }
            archive_prompt(root, &legacy, "prompts", name, false);
            if prune_stock
                && *name != "base.md"
                && let Err(error) = archive_stock_family(root, name, content, &legacy)
                && error.kind() != ErrorKind::NotFound
            {
                tracing::warn!(prompt = name, %error, "Could not archive unused bundled prompt");
            }
        }
        if prune_stock {
            seed(&provider_marker, b"1\n")?;
        }
        if import {
            seed(&marker, b"1\n")?;
        }
        Ok(())
    }

    fn seed_prompt(
        &self,
        root: &Path,
        directory: &str,
        name: &str,
        template: &str,
        legacy: Option<(&Path, bool)>,
        defaults: bool,
    ) -> Result<(), Error> {
        let directory = root.join(directory);
        self.check(&directory)?;
        let target = directory.join(name);
        if existing_file(&target).map_err(|cause| io_error(&target, cause))? {
            return Ok(());
        }
        let id = name
            .strip_suffix(".md")
            .expect("canonical prompt extension");
        let role = directory.ends_with("agents");
        let content = if let Some((source, markdown)) = legacy
            && existing_file(source).map_err(|cause| io_error(source, cause))?
        {
            if !canonical_existing(source)?.starts_with(canonical_existing(root)?) {
                return Err(io_error(
                    source,
                    io::Error::new(
                        ErrorKind::InvalidData,
                        "legacy prompt resolves outside its resource root",
                    ),
                ));
            }
            let raw = match fs::read(source) {
                Ok(raw) => raw,
                Err(cause)
                    if cause.kind() == ErrorKind::NotFound
                        && existing_file(&target).map_err(|cause| io_error(&target, cause))? =>
                {
                    // A concurrent startup published the replacement and archived its source.
                    return Ok(());
                }
                Err(cause) => return Err(io_error(source, cause)),
            };
            let raw =
                String::from_utf8_lossy(raw.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&raw));
            if role && markdown {
                mark_role(&raw, id).map_err(|cause| io_error(source, cause))?
            } else if role {
                format!("---\nid: {id}\nbuiltin_role: true\n---\n{raw}")
            } else {
                format!("---\nid: {id}\n---\n{raw}")
            }
        } else if defaults && role {
            mark_role(template, id).map_err(|cause| io_error(&target, cause))?
        } else if defaults {
            if let Some(rest) = template.strip_prefix("---\n") {
                format!("---\nid: {id}\n{rest}")
            } else {
                format!("---\nid: {id}\n---\n{template}")
            }
        } else {
            return Ok(());
        };
        if !canonical_existing(&directory)?.starts_with(canonical_existing(root)?) {
            return Err(io_error(
                &directory,
                io::Error::new(
                    ErrorKind::InvalidData,
                    "canonical prompt destination is outside its resource root",
                ),
            ));
        }
        fs::create_dir_all(&directory).map_err(|cause| io_error(&directory, cause))?;
        seed(&target, content.as_bytes())
    }

    pub(crate) fn materialize_family_prompt(
        configuration: &Path,
        repository: Option<&Path>,
        name: &str,
        template: &str,
    ) -> Result<(), crate::resources::discovery::Error> {
        use crate::resources::discovery;

        let legacy_name = legacy_provider_name(name);
        let mut source_root = configuration;
        let mut legacy_body = None;
        for root in std::iter::once(configuration).chain(repository) {
            let legacy = root.join("prompts").join(&legacy_name);
            if fs::symlink_metadata(&legacy).is_ok_and(|metadata| metadata.is_file())
                && fs::canonicalize(&legacy).ok()
                    == fs::canonicalize(root)
                        .ok()
                        .map(|root| root.join("prompts").join(&legacy_name))
            {
                let body = match fs::read_to_string(&legacy) {
                    Ok(body) => body,
                    Err(error) if error.kind() == ErrorKind::NotFound => {
                        if root.join("prompts").join(name).is_file() {
                            return Ok(());
                        }
                        continue;
                    }
                    Err(error) => return Err(discovery::io(&legacy, error)),
                };
                legacy_body = Some(body.strip_prefix('\u{feff}').unwrap_or(&body).to_owned());
                source_root = root;
                break;
            }
        }
        let directory = source_root.join("prompts");
        let path = directory.join(name);
        let publish = || {
            let expected = fs::canonicalize(source_root)?.join("prompts");
            if canonical_existing(&directory).map_err(io::Error::other)? != expected {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "model-family prompt directory is outside its resource root",
                ));
            }
            fs::create_dir_all(&directory)?;
            let contents = seeded_prompt(name, legacy_body.as_deref().unwrap_or(template));
            seed_if_missing(&path, contents.as_bytes())
        };
        publish().map_err(|cause| discovery::io(&path, cause))?;
        archive_prompt(
            source_root,
            &directory.join(legacy_name),
            "prompts",
            name,
            false,
        );
        Ok(())
    }

    pub(super) fn validate(&self) -> Result<(), Error> {
        for path in [
            &self.home,
            &self.os_home,
            &self.data,
            &self.cache,
            &self.config,
            &self.state,
            &self.tmp,
            &self.log,
            &self.bin,
            &self.repos,
        ] {
            self.check(path)?;
        }
        Ok(())
    }

    pub(super) fn check(&self, path: &Path) -> Result<(), Error> {
        let Some(root) = &self.development_root else {
            return Ok(());
        };
        let path = absolute(path)?;
        if !path.starts_with(root)
            || !canonical_existing(&path)?.starts_with(canonical_existing(root)?)
        {
            return Err(Error {
                path: Some(path.clone()),
                virtual_source: None,
                message: format!(
                    "Path {} escapes the development root {}",
                    path.display(),
                    root.display()
                ),
                cause: None,
            });
        }
        Ok(())
    }

    pub(super) fn discovery_boundary(&self) -> Option<&Path> {
        self.development_root.as_deref()
    }
}

fn previous_role_source(path: &Path, name: &str, completed_v1: bool) -> Result<bool, Error> {
    if !existing_file(path).map_err(|cause| io_error(path, cause))? {
        return Ok(false);
    }
    if completed_v1 {
        return Ok(true);
    }
    // A partial v1 bootstrap labeled its files, even before publishing its marker.
    // Before v1 the same subdirectory could contain ordinary custom agents.
    let content = fs::read_to_string(path).map_err(|cause| io_error(path, cause))?;
    Ok(crate::resources::discovery::markdown::parse(&content)
        .ok()
        .and_then(|prompt| prompt.data.get("id").cloned())
        == name
            .strip_suffix(".md")
            .map(|id| crate::resources::discovery::markdown::Value::String(id.into())))
}

fn legacy_provider_name(name: &str) -> String {
    format!(
        "{}.txt",
        name.strip_suffix(".md")
            .expect("canonical prompt extension")
    )
}

fn seeded_prompt(name: &str, body: &str) -> String {
    let id = name
        .strip_suffix(".md")
        .expect("canonical prompt extension");
    format!("---\nid: {id}\n---\n{body}")
}

fn mark_role(raw: &str, id: &str) -> io::Result<String> {
    use crate::resources::{agent::prompts, discovery::markdown};

    let parsed = markdown::parse(raw)
        .map_err(|cause| io::Error::new(ErrorKind::InvalidData, cause.to_string()))?;
    if let Some((opening, rest)) = raw.split_once('\n')
        && opening.starts_with("---")
        && !opening.starts_with("----")
    {
        if prompts::is_builtin_role(&parsed.data) {
            return Ok(raw.into());
        }
        if opening[3..].trim() == "json" {
            use ycoding_schema::{JsonValue, stringify_json};

            let invalid =
                |cause: markdown::Error| io::Error::new(ErrorKind::InvalidData, cause.to_string());
            let JsonValue::Object(mut fields) = parsed.data.json().map_err(invalid)? else {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "role frontmatter must be an object",
                ));
            };
            if parsed.data.get("id").is_none() {
                fields.insert("id".into(), JsonValue::String(id.into()));
            }
            fields.insert("builtin_role".into(), JsonValue::Bool(true));
            return Ok(format!(
                "---json\n{}\n---\n{}",
                stringify_json(&JsonValue::Object(fields)),
                parsed.content
            ));
        }
        // Preserve existing frontmatter and body from the previously active definition.
        let identity = if parsed.data.get("id").is_none() {
            format!("id: {id}\n")
        } else {
            String::new()
        };
        return Ok(format!("{opening}\n{identity}builtin_role: true\n{rest}"));
    }
    Ok(format!("---\nid: {id}\nbuiltin_role: true\n---\n{raw}"))
}

fn legacy_prompt_body(raw: &str, markdown: bool) -> io::Result<String> {
    if markdown {
        crate::resources::discovery::markdown::parse(raw)
            .map(|markdown| markdown.content)
            .map_err(|cause| io::Error::new(ErrorKind::InvalidData, cause.to_string()))
    } else {
        Ok(raw.into())
    }
}

fn archive_prompt(root: &Path, legacy: &Path, directory: &str, name: &str, markdown: bool) {
    let target = root.join(directory).join(name);
    if let Err(error) = archive_equivalent_prompt(root, legacy, &target, name, markdown)
        && error.kind() != ErrorKind::NotFound
    {
        tracing::warn!(path = %legacy.display(), %error, "Could not archive legacy prompt");
    }
}

fn archive_equivalent_prompt(
    root: &Path,
    legacy: &Path,
    target: &Path,
    name: &str,
    markdown: bool,
) -> io::Result<()> {
    if !fs::symlink_metadata(legacy)?.is_file() || !fs::symlink_metadata(target)?.is_file() {
        return Ok(());
    }
    let root_real = fs::canonicalize(root)?;
    for path in [legacy, target] {
        if fs::canonicalize(path)?
            != root_real.join(path.strip_prefix(root).expect("resource path"))
        {
            return Ok(());
        }
    }

    let legacy_bytes = fs::read(legacy)?;
    let Ok(legacy_text) = str::from_utf8(&legacy_bytes) else {
        return Ok(());
    };
    let legacy_text = legacy_text.strip_prefix('\u{feff}').unwrap_or(legacy_text);
    let Ok(legacy_body) = legacy_prompt_body(legacy_text, markdown) else {
        return Ok(());
    };
    let canonical_text = fs::read_to_string(target)?;
    let Ok(canonical_body) =
        crate::resources::agent::prompts::validated_prompt(target, name, &canonical_text)
    else {
        return Ok(());
    };
    if canonical_body.content.is_empty() || canonical_body.content != legacy_body {
        return Ok(());
    }
    if target
        .parent()
        .is_some_and(|parent| parent.ends_with("agents"))
    {
        use crate::resources::agent;
        let mut role = agent::empty(name.strip_suffix(".md").expect("role filename").into());
        if agent::builtin::apply_role_metadata(&mut role, &canonical_body).is_err() {
            return Ok(());
        }
    }

    let tier = legacy
        .parent()
        .is_some_and(|parent| parent.ends_with("agents/builtin"));
    move_to_prompt_archive(
        root,
        &root_real,
        legacy,
        Some(target),
        if tier { "builtin-" } else { "" },
    )
}

fn archive_stock_family(root: &Path, name: &str, template: &str, legacy: &Path) -> io::Result<()> {
    match fs::symlink_metadata(legacy) {
        Ok(_) => return Ok(()), // A differing legacy customization is still present.
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let path = root.join("prompts").join(name);
    if !fs::symlink_metadata(&path)?.is_file() {
        return Ok(());
    }
    let root_real = fs::canonicalize(root)?;
    if fs::canonicalize(&path)? != root_real.join("prompts").join(name)
        || fs::read(&path)? != seeded_prompt(name, template).as_bytes()
    {
        return Ok(());
    }
    // The shipped body is still available for materialization by the actual model route.
    move_to_prompt_archive(root, &root_real, &path, None, "unused-")
}

fn move_to_prompt_archive(
    root: &Path,
    root_real: &Path,
    legacy: &Path,
    replacement: Option<&Path>,
    prefix: &str,
) -> io::Result<()> {
    let archive = root.join(".legacy-prompts-v1");
    match private_directory(&archive) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let archive_metadata = fs::symlink_metadata(&archive)?;
    if !archive_metadata.is_dir()
        || fs::canonicalize(&archive)? != root_real.join(".legacy-prompts-v1")
    {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "legacy prompt archive must be a local directory",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if archive_metadata.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "legacy prompt archive must be private",
            ));
        }

        // Persist canonical publication before removing the old active directory entry.
        if let Some(target) = replacement {
            fs::File::open(target)?.sync_all()?;
            for directory in target
                .ancestors()
                .skip(1)
                .take_while(|directory| *directory != root)
            {
                fs::File::open(directory)?.sync_all()?;
            }
        }
        fs::File::open(root)?.sync_all()?;
    }
    let legacy_name = legacy.file_name().expect("legacy prompt filename");
    #[cfg(not(unix))]
    let _ = replacement;
    let mut entry_name = std::ffi::OsString::from(prefix);
    entry_name.push(legacy_name);
    let mut entry = archive.join(&entry_name);
    for serial in 1_u64.. {
        match private_directory(&entry) {
            Ok(()) => break,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                let mut numbered = entry_name.clone();
                numbered.push(format!(".{serial}"));
                entry = archive.join(numbered);
            }
            Err(error) => return Err(error),
        }
    }
    #[cfg(unix)]
    fs::File::open(&archive)?.sync_all()?;

    // A new private directory gives this rename an unused target. The rename retains
    // the original file and its metadata even when its frontmatter differs.
    if let Err(error) = fs::rename(legacy, entry.join(legacy_name)) {
        let _ = fs::remove_dir(&entry);
        return Err(error);
    }
    #[cfg(unix)]
    for directory in [
        &entry,
        &archive,
        legacy.parent().expect("legacy prompt parent"),
    ] {
        fs::File::open(directory)?.sync_all()?;
    }
    Ok(())
}

#[cfg(unix)]
fn private_directory(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(path)
}

#[cfg(not(unix))]
fn private_directory(path: &Path) -> io::Result<()> {
    fs::create_dir(path)
}

fn xdg(env: &BTreeMap<String, String>, key: &str, default: PathBuf) -> PathBuf {
    env.get(key)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map_or(default, |path| path.join("ycoding"))
}

fn xdg_override(env: &BTreeMap<String, String>, key: &str) -> bool {
    env.get(key)
        .is_some_and(|path| Path::new(path).is_absolute())
}

fn owned_directory(path: &Path) -> Result<bool, Error> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(io_error(path, error)),
    };
    Ok(metadata.is_dir() && owned(&metadata))
}

#[cfg(unix)]
fn owned(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    metadata.uid() == unsafe { libc::geteuid() }
}

#[cfg(not(unix))]
fn owned(_: &fs::Metadata) -> bool {
    true
}

fn check_migration_path(home: &Path, path: &Path) -> Result<(), Error> {
    let relative = path
        .strip_prefix(home)
        .map_err(|_| io_error(path, ErrorKind::InvalidInput.into()))?;
    let mut path = home.to_owned();
    for part in relative {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_dir() && owned(&metadata) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(io_error(&path, error)),
            Ok(_) => {
                return Err(io_error(
                    &path,
                    io::Error::new(
                        ErrorKind::PermissionDenied,
                        "migration requires an owned directory, not a symlink or other file",
                    ),
                ));
            }
        }
    }
    Ok(())
}

fn hold_legacy_leases(
    root: &Path,
    matches_lease: impl Fn(&str) -> bool,
    leases: &mut Vec<fs::File>,
) -> Result<(), Error> {
    for entry in fs::read_dir(root).map_err(|cause| io_error(root, cause))? {
        let entry = entry.map_err(|cause| io_error(root, cause))?;
        let path = entry.path();
        if !matches_lease(entry.file_name().to_string_lossy().as_ref())
            || !fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_file())
        {
            continue;
        }
        let lease = fs::File::open(&path).map_err(|cause| io_error(&path, cause))?;
        match lease.try_lock_shared() {
            Ok(()) => leases.push(lease),
            Err(fs::TryLockError::WouldBlock) => {
                return Err(Error {
                    path: Some(path.clone()),
                    virtual_source: None,
                    message: format!(
                        "Cannot migrate legacy directory {}: a legacy runtime still holds {}. Stop it and retry.",
                        root.display(),
                        path.display()
                    ),
                    cause: None,
                });
            }
            Err(fs::TryLockError::Error(cause)) => return Err(io_error(&path, cause)),
        }
    }
    Ok(())
}

fn migrate_directory(legacy: &Path, target: &Path) -> io::Result<()> {
    match fs::symlink_metadata(target) {
        Ok(metadata) if metadata.is_dir() && owned(&metadata) => merge_directory(legacy, target),
        Ok(_) => Err(ErrorKind::PermissionDenied.into()),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            move_path(legacy, target)
        }
        Err(error) => Err(error),
    }
}

fn move_path(source: &Path, target: &Path) -> io::Result<()> {
    match fs::rename(source, target) {
        Err(error) if error.kind() == ErrorKind::CrossesDevices => copy_path(source, target),
        result => result,
    }
}

fn copy_path(source: &Path, target: &Path) -> io::Result<()> {
    let parent = target.parent().ok_or(ErrorKind::InvalidInput)?;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let staging = loop {
        let staging = parent.join(format!(
            ".migration-{}-{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        match private_directory(&staging) {
            Ok(()) => break staging,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };
    let candidate = staging.join("entry");
    let publication = copy_tree(source, &candidate).and_then(|()| fs::rename(&candidate, target));
    let cleanup = fs::remove_dir_all(staging);
    publication?;
    cleanup?;
    #[cfg(unix)]
    fs::File::open(parent)?.sync_all()?;
    if fs::symlink_metadata(source)?.is_dir() {
        fs::remove_dir_all(source)
    } else {
        fs::remove_file(source)
    }
}

fn copy_tree(source: &Path, target: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(source)?;
    if !owned(&metadata) {
        return Err(ErrorKind::PermissionDenied.into());
    }
    if metadata.is_symlink() {
        #[cfg(unix)]
        {
            return std::os::unix::fs::symlink(fs::read_link(source)?, target);
        }
        #[cfg(not(unix))]
        {
            return fs::copy(source, target).map(drop);
        }
    }
    if !metadata.is_dir() {
        fs::copy(source, target)?;
        #[cfg(unix)]
        fs::File::open(target)?.sync_all()?;
        return Ok(());
    }
    fs::create_dir(target)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        copy_tree(&entry.path(), &target.join(entry.file_name()))?;
    }
    #[cfg(unix)]
    let directory = fs::File::open(target)?;
    fs::set_permissions(target, metadata.permissions())?;
    #[cfg(unix)]
    directory.sync_all()?;
    Ok(())
}

fn merge_directory(legacy: &Path, target: &Path) -> io::Result<()> {
    for entry in fs::read_dir(legacy)? {
        let entry = entry?;
        let name = entry.file_name();
        let (source, destination) = (entry.path(), target.join(&name));
        let source_metadata = fs::symlink_metadata(&source)?;
        let destination_metadata = match fs::symlink_metadata(&destination) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                move_path(&source, &destination)?;
                continue;
            }
            Err(error) => return Err(error),
        };
        if !owned(&source_metadata) || !owned(&destination_metadata) {
            continue;
        }
        if source_metadata.is_dir() && destination_metadata.is_dir() {
            merge_directory(&source, &destination)?;
        } else if source_metadata.is_file() && destination_metadata.is_file() {
            let legacy_content = fs::read(&source)?;
            let target_content = fs::read(&destination)?;
            if legacy_content == target_content {
                fs::remove_file(&source)?;
            } else if seeded(&name.to_string_lossy(), &target_content) {
                move_path(&source, &destination)?;
            }
        }
    }
    // A non-empty legacy directory keeps the entries the target retained.
    let _ = fs::remove_dir(legacy);
    Ok(())
}

fn seeded(name: &str, content: &[u8]) -> bool {
    matches!(
        name,
        ".canonical-prompt-layout-v1" | ".canonical-agent-layout-v2" | ".lazy-provider-prompts-v1"
    ) || (name == "ycoding.jsonc" && content.trim_ascii() == b"{}")
}

pub(super) fn absolute(path: &Path) -> Result<PathBuf, Error> {
    let path = if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir()
            .map_err(|cause| io_error(path, cause))?
            .join(path)
    };
    Ok(path
        .components()
        .fold(PathBuf::new(), |mut result, component| {
            match component {
                Component::CurDir => {}
                Component::ParentDir => {
                    result.pop();
                }
                component => result.push(component),
            }
            result
        }))
}

pub(super) fn canonical_existing(path: &Path) -> Result<PathBuf, Error> {
    let mut existing = path;
    let mut missing = Vec::new();
    loop {
        match fs::canonicalize(existing) {
            Ok(mut canonical) => {
                for component in missing.into_iter().rev() {
                    canonical.push(component);
                }
                return Ok(canonical);
            }
            Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => {
                let Some(name) = existing.file_name() else {
                    return Err(io_error(existing, cause));
                };
                missing.push(name.to_owned());
                let Some(parent) = existing.parent() else {
                    return Err(io_error(existing, cause));
                };
                existing = parent;
            }
            Err(cause) => return Err(io_error(existing, cause)),
        }
    }
}

pub(super) fn io_error(path: &Path, cause: std::io::Error) -> Error {
    Error {
        path: Some(path.into()),
        virtual_source: None,
        message: format!(
            "Configuration filesystem operation failed at {}: {cause}",
            path.display()
        ),
        cause: Some(cause),
    }
}

#[cfg(all(unix, test))]
#[test]
fn cross_device_copy_failure_keeps_the_source_and_does_not_publish_partial_data() {
    use std::os::unix::net::UnixListener;

    let root = std::env::temp_dir().join(format!("ym-{}", std::process::id()));
    private_directory(&root).unwrap();
    let source = root.join("s");
    let target = root.join("t");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("record"), "fixture").unwrap();
    let socket = source.join("x");
    let listener = UnixListener::bind(&socket).unwrap();

    let failure = copy_path(&source, &target);
    let record = fs::read_to_string(source.join("record")).unwrap();
    let published = target.exists();
    let entries = fs::read_dir(&root).unwrap().count();
    drop(listener);
    fs::remove_file(socket).unwrap();
    copy_path(&source, &target).unwrap();
    let moved = fs::read_to_string(target.join("record")).unwrap();
    let source_removed = !source.exists();
    fs::remove_dir_all(root).unwrap();

    assert!(failure.is_err());
    assert_eq!(record, "fixture");
    assert!(!published);
    assert_eq!(entries, 1);
    assert_eq!(moved, "fixture");
    assert!(source_removed);
}
