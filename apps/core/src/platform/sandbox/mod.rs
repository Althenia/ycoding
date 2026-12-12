use super::{git, process::Command};
use crate::{resources::config::Configuration, session::autonomy::ExecutionMode};
use std::{
    io,
    path::{Path, PathBuf},
};
use ycoding_schema::{DomainDecode, JsonValue, LosslessString, permission};

mod backend;
pub use backend::{Backend, Network, Policy, Unavailable, confine};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub writable_paths: Vec<PathBuf>,
    pub network: Network,
}

pub fn configured(config: &Configuration) -> Settings {
    configured_with_restrictions(config, &[])
}

fn configured_with_restrictions(
    config: &Configuration,
    restrictions: &[permission::Rule],
) -> Settings {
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
        .writable_paths
        .extend(permitted_directories(config, home, restrictions));
    settings
}

const HARNESS_PATHS: [&str; 3] = [".claude", ".claude.json", ".gemini"];

fn permitted_directories(
    config: &Configuration,
    home: &Path,
    restrictions: &[permission::Rule],
) -> Vec<PathBuf> {
    let Some(home) = home.to_str() else {
        return Vec::new();
    };
    let configured = config
        .values("permissions")
        .filter_map(|value| Vec::<permission::Rule>::decode(value).ok())
        .flatten()
        .collect::<Vec<_>>();
    let action = LosslessString::from("external_directory");
    let configured = configured
        .into_iter()
        .map(|mut rule| {
            if crate::tools::policy::wildcard(&action, &rule.action) {
                let mut path_rule = rule.clone();
                path_rule.action = action.clone();
                rule.resource =
                    crate::tools::policy::expand_permissions(&[path_rule], &home.into())
                        .remove(0)
                        .resource;
            }
            rule
        })
        .collect::<Vec<_>>();
    let rules = configured;
    let restrictions = restrictions
        .iter()
        .filter(|rule| rule.effect.0.as_str() == Some("deny"))
        .map(|rule| {
            let mut rule = rule.clone();
            if crate::tools::policy::wildcard(&action, &rule.action) {
                let mut path_rule = rule.clone();
                path_rule.action = action.clone();
                rule.resource =
                    crate::tools::policy::expand_permissions(&[path_rule], &home.into())
                        .remove(0)
                        .resource;
            }
            rule
        })
        .collect::<Vec<_>>();
    let applies = |rule: &permission::Rule| crate::tools::policy::wildcard(&action, &rule.action);
    rules
        .iter()
        .filter(|rule| {
            rule.action.as_str() == Some("external_directory")
                && rule.effect.0.as_str() == Some("allow")
        })
        .filter_map(|rule| directory_root(rule.resource.as_str()?))
        .filter(|root| {
            let resource = LosslessString::from(format!("{}/*", root.display()));
            crate::tools::policy::evaluate(&action, &resource, &rules)
                .effect
                .0
                .as_str()
                == Some("allow")
                && !rules.iter().chain(&restrictions).any(|rule| {
                    applies(rule)
                        && rule.effect.0.as_str() != Some("allow")
                        && rule
                            .resource
                            .as_str()
                            .is_none_or(|resource| overlaps(root, resource))
                })
        })
        .collect()
}

fn directory_root(resource: &str) -> Option<PathBuf> {
    let directory = resource
        .strip_suffix("/**")
        .or_else(|| resource.strip_suffix("/*"))?;
    let path = Path::new(directory);
    (path.is_absolute()
        && !directory.contains(['*', '?', '\\'])
        && !path
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir)))
    .then(|| path.to_path_buf())
}

fn overlaps(root: &Path, resource: &str) -> bool {
    let normalized = resource.replace('\\', "/");
    let prefix = &normalized[..normalized.find(['*', '?']).unwrap_or(normalized.len())];
    let path = Path::new(prefix);
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return true;
    }
    let intersects = |left: &str, right: &str| left.starts_with(right) || right.starts_with(left);
    if intersects(&root.to_string_lossy(), prefix) {
        return true;
    }
    let Some(real_root) = std::fs::canonicalize(root).ok() else {
        return true;
    };
    let mut ancestor = path;
    loop {
        if let Ok(real_prefix) = std::fs::canonicalize(ancestor) {
            let suffix = path.strip_prefix(ancestor).unwrap_or(Path::new(""));
            let resolved = real_prefix.join(suffix);
            return intersects(&real_root.to_string_lossy(), &resolved.to_string_lossy());
        }
        let Some(parent) = ancestor.parent() else {
            return true;
        };
        ancestor = parent;
    }
}

pub fn policy(directory: &Path, config: &Configuration) -> Policy {
    policy_with_restrictions(directory, config, &[])
}

pub fn policy_with_restrictions(
    directory: &Path,
    config: &Configuration,
    restrictions: &[permission::Rule],
) -> Policy {
    let settings = configured_with_restrictions(config, restrictions);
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
        .chain(HARNESS_PATHS.iter().map(|path| roots.home.join(path)))
        .chain(settings.writable_paths);
    Policy::new(all_roots, settings.network)
}

pub fn prepare(
    command: Command,
    execution: ExecutionMode,
    directory: &Path,
    config: &Configuration,
) -> io::Result<Command> {
    prepare_with_restrictions(command, execution, directory, config, &[])
}

pub fn prepare_with_restrictions(
    command: Command,
    execution: ExecutionMode,
    directory: &Path,
    config: &Configuration,
    restrictions: &[permission::Rule],
) -> io::Result<Command> {
    match execution {
        ExecutionMode::FullAccess => Ok(command),
        ExecutionMode::Sandboxed => confine(
            command,
            &policy_with_restrictions(directory, config, restrictions),
        )
        .map_err(Into::into),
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
