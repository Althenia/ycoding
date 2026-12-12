use super::{git, process::Command};
use crate::{resources::config::Configuration, session::autonomy::ExecutionMode};
use std::{
    io,
    path::{Path, PathBuf},
};
use ycoding_schema::JsonValue;

mod backend;
pub use backend::{Backend, Network, Policy, Unavailable, confine};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub writable_paths: Vec<PathBuf>,
    pub network: Network,
}

pub fn configured(config: &Configuration) -> Settings {
    let home = &config.roots().home;
    let mut settings = Settings::default();
    for entry in config.values("sandbox") {
        let JsonValue::Object(sandbox) = entry else {
            continue;
        };
        if let Some(JsonValue::Array(paths)) = sandbox.get(&"writable_paths".into()) {
            for path in paths {
                if let JsonValue::String(text) = path
                    && let Some(raw) = text.as_str()
                    && let Some(expanded) = expand_path(raw, home)
                {
                    settings.writable_paths.push(expanded);
                }
            }
        }
        if let Some(JsonValue::String(network)) = sandbox.get(&"network".into()) {
            match network.as_str() {
                Some("allow") => settings.network = Network::Allow,
                Some("deny") => settings.network = Network::Deny,
                _ => {}
            }
        }
    }
    settings
}

pub fn policy(directory: &Path, config: &Configuration) -> Policy {
    let settings = configured(config);
    let roots = config.roots();
    let all_roots = workspace_roots(directory)
        .into_iter()
        .chain([
            roots.data.clone(),
            roots.state.clone(),
            roots.cache.clone(),
            roots.tmp.clone(),
            roots.log.clone(),
        ])
        .chain(settings.writable_paths);
    Policy::new(all_roots, settings.network)
}

pub fn prepare(
    command: Command,
    execution: ExecutionMode,
    directory: &Path,
    config: &Configuration,
) -> io::Result<Command> {
    match execution {
        ExecutionMode::FullAccess => Ok(command),
        ExecutionMode::Sandboxed => {
            confine(command, &policy(directory, config)).map_err(Into::into)
        }
    }
}

fn expand_path(raw: &str, home: &Path) -> Option<PathBuf> {
    if raw.is_empty() || raw.contains('\0') {
        return None;
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return Some(if rest.is_empty() {
            home.to_path_buf()
        } else {
            home.join(rest)
        });
    }
    let path = Path::new(raw);
    path.is_absolute().then(|| path.to_path_buf())
}

fn workspace_roots(directory: &Path) -> Vec<PathBuf> {
    if let Ok(Some(repository)) = git::Service::new(64 * 1024).discover(directory) {
        return vec![
            repository.worktree,
            repository.common_directory,
            repository.git_directory,
        ];
    }
    let normalized = std::path::absolute(directory).unwrap_or_else(|_| directory.to_path_buf());
    if let Some(store) = normalized
        .ancestors()
        .map(|parent| parent.join(".hg"))
        .find(|store| store.exists())
        && let Some(worktree) = store.parent()
    {
        return vec![worktree.to_path_buf()];
    }
    vec![normalized]
}
