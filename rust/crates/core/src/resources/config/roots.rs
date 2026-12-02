use super::Error;
use std::{
    collections::BTreeMap,
    fs,
    io::{self, ErrorKind, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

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
    pub fn runtime(
        home: &Path,
        temp: &Path,
        env: &BTreeMap<String, String>,
    ) -> Result<Self, Error> {
        let home = absolute(home)?;
        let data = xdg(env, "XDG_DATA_HOME", home.join(".local/share")).join("ycoding");
        let cache = xdg(env, "XDG_CACHE_HOME", home.join(".cache")).join("ycoding");
        let config = match env.get("YCODING_CONFIG_DIR") {
            Some(config) => PathBuf::from(config),
            None => xdg(env, "XDG_CONFIG_HOME", home.join(".config")).join("ycoding"),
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
            state: xdg(env, "XDG_STATE_HOME", home.join(".local/state")).join("ycoding"),
            tmp: absolute(temp)?.join("ycoding"),
            development_root: None,
        })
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
        if !defaults && !import {
            return Ok(());
        }
        for (name, content) in SEEDS {
            self.seed_prompt(root, "prompts", name, content, None, defaults)?;
        }
        for (name, content) in ROLE_SEEDS {
            let legacy = import.then(|| root.join("prompts").join(name));
            self.seed_prompt(
                root,
                "agents/builtin",
                name,
                content,
                legacy.as_deref(),
                defaults,
            )?;
        }
        for (name, content) in SYSTEM_PROMPT_SEEDS {
            let id = name
                .strip_suffix(".md")
                .expect("canonical prompt extension");
            let legacy = import.then(|| root.join("prompts").join(format!("{id}.txt")));
            self.seed_prompt(root, "prompts", name, content, legacy.as_deref(), defaults)?;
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
        legacy: Option<&Path>,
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
        let content = if let Some(source) = legacy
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
            let raw = fs::read(source).map_err(|cause| io_error(source, cause))?;
            let raw =
                String::from_utf8_lossy(raw.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&raw));
            let body = if template.starts_with("---\n") {
                crate::resources::discovery::markdown::parse(&raw)
                    .map_err(|cause| {
                        io_error(
                            source,
                            io::Error::new(ErrorKind::InvalidData, cause.to_string()),
                        )
                    })?
                    .content
            } else {
                raw.into_owned()
            };
            format!("---\nid: {id}\n---\n{body}")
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

fn xdg(env: &BTreeMap<String, String>, key: &str, default: PathBuf) -> PathBuf {
    env.get(key)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or(default)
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

fn canonical_existing(path: &Path) -> Result<PathBuf, Error> {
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
