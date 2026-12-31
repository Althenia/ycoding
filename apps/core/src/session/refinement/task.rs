use super::{Stop, digest};
use crate::{
    exec::CancellationToken,
    platform::{git, worktree},
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const LOCK_BYTES: usize = 2 * 1024 * 1024;
const MANIFEST_BYTES: usize = 64 * 1024;
const MAX_PACKAGES: usize = 64;
pub(super) const ANSWER_BYTES: usize = 2048;

#[derive(Clone)]
pub struct Task {
    pub(super) root: PathBuf,
    repository: String,
    revision: String,
    pub(super) graph: String,
    pub(super) primary: Build,
    pub(super) held_out: Build,
}

#[derive(Clone)]
pub(super) struct Build {
    pub id: String,
    pub input: String,
    waves: Vec<Vec<usize>>,
}

impl Build {
    pub fn signals(&self) -> u32 {
        self.waves
            .iter()
            .map(Vec::len)
            .sum::<usize>()
            .saturating_sub(1) as u32
    }

    pub fn verify(&self, answer: &str) -> bool {
        answer.len() <= ANSWER_BYTES
            && serde_json::from_str::<Vec<Vec<usize>>>(answer)
                .is_ok_and(|waves| waves == self.waves)
    }
}

impl Task {
    pub fn prepare(root: &Path, manifest: &Path) -> Result<Self, Stop> {
        let path = manifest.to_str().ok_or(Stop::UnsafeInput)?;
        if path.len() > 512
            || path.rsplit('/').next() != Some("Cargo.toml")
            || path
                .split('/')
                .any(|s| !identifier(s) || s.starts_with('.'))
        {
            return Err(Stop::UnsafeInput);
        }
        let root = fs::canonicalize(root).map_err(|_| Stop::NotRepository)?;
        let git = git::Service::new(LOCK_BYTES).for_housekeeping(
            Instant::now() + Duration::from_secs(5),
            CancellationToken::new(),
        );
        let found = git
            .discover(&root)
            .map_err(|_| Stop::NotRepository)?
            .filter(|repo| repo.worktree == root)
            .ok_or(Stop::NotRepository)?;
        let repository = worktree::repository_key(&found, "refinement", &root)
            .map_err(|_| Stop::NotRepository)?;
        let revision = git
            .head(&found)
            .map_err(|_| Stop::NotRepository)?
            .filter(|id| matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or(Stop::NotRepository)?;
        let manifest = blob(&git, &root, &revision, path, MANIFEST_BYTES)?;
        let name = package(&manifest)?;
        let lock = blob(&git, &root, &revision, "Cargo.lock", LOCK_BYTES)?;
        let packages = locals(&lock)?;
        let names = packages.keys().copied().collect::<Vec<_>>();
        let changed = names
            .binary_search(&name)
            .map_err(|_| Stop::UnsupportedTask)?;
        let nodes = packages
            .values()
            .map(|dependencies| {
                dependencies
                    .iter()
                    .filter_map(|dep| names.binary_search(dep).ok())
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        let graph = serde_json::to_string(&nodes).map_err(|_| Stop::UnsupportedTask)?;
        if graph.len() > 4096 {
            return Err(Stop::UnsupportedTask);
        }
        let build = |target| -> Result<Build, Stop> {
            let input = format!(
                "Package {target} changed. The index in this JSON array is a local package ID; its value lists its direct local dependencies. Compute the rebuild schedule: {graph}"
            );
            Ok(Build {
                id: digest(&format!("cargo-rebuild/v1:{repository}:{input}")),
                input,
                waves: schedule(&nodes, target)?,
            })
        };
        let primary = build(changed)?;
        let held_out = (1..nodes.len())
            .map(|offset| (changed + offset) % nodes.len())
            .find(|&target| nodes.iter().any(|edges| edges.contains(&target)))
            .ok_or(Stop::UnsupportedTask)?;
        let held_out = build(held_out)?;
        if primary.signals() == 0 {
            return Err(Stop::UnsupportedTask);
        }
        Ok(Self {
            root,
            repository,
            revision,
            graph: digest(&graph),
            primary,
            held_out,
        })
    }

    pub fn repository(&self) -> &str {
        &self.repository
    }
    pub fn revision(&self) -> &str {
        &self.revision
    }
    pub fn id(&self) -> &str {
        &self.primary.id
    }
    pub fn held_out_id(&self) -> &str {
        &self.held_out.id
    }
    pub fn input(&self) -> &str {
        &self.primary.input
    }
    pub fn verify(&self, answer: &str) -> bool {
        self.primary.verify(answer)
    }
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
}

pub(super) fn blob(
    git: &git::Service,
    root: &Path,
    revision: &str,
    path: &str,
    max: usize,
) -> Result<String, Stop> {
    let entry = git
        .checked(
            "refinement",
            root,
            &[
                "--literal-pathspecs",
                "ls-tree",
                "-lz",
                revision,
                "--",
                path,
            ],
            None,
            None,
        )
        .map_err(|_| Stop::UnsupportedTask)?;
    let entry = std::str::from_utf8(&entry.stdout).map_err(|_| Stop::UnsafeInput)?;
    let (meta, name) = entry.split_once('\t').ok_or(Stop::UnsupportedTask)?;
    let parts = meta.split_ascii_whitespace().collect::<Vec<_>>();
    let ["100644", "blob", object, length] = parts.as_slice() else {
        return Err(Stop::UnsafeInput);
    };
    let length = length.parse::<usize>().map_err(|_| Stop::UnsupportedTask)?;
    if name.strip_suffix('\0') != Some(path) || length > max || length == 0 {
        return Err(Stop::UnsafeInput);
    }
    let output = git
        .checked(
            "refinement",
            root,
            &["cat-file", "blob", object],
            None,
            None,
        )
        .map_err(|_| Stop::UnsupportedTask)?;
    if output.stdout.len() != length {
        return Err(Stop::UnsupportedTask);
    }
    String::from_utf8(output.stdout).map_err(|_| Stop::UnsupportedTask)
}

fn package(manifest: &str) -> Result<&str, Stop> {
    let mut lines = manifest
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with('#'));
    if lines.next() != Some("[package]") {
        return Err(Stop::UnsupportedTask);
    }
    lines
        .next()
        .and_then(|s| s.strip_prefix("name = \""))
        .and_then(|s| s.strip_suffix('"'))
        .filter(|name| identifier(name))
        .ok_or(Stop::UnsupportedTask)
}

fn locals(lock: &str) -> Result<BTreeMap<&str, Vec<&str>>, Stop> {
    let mut records = lock.split("[[package]]");
    let header = records
        .next()
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with('#'))
        .collect::<Vec<_>>();
    if !matches!(header.as_slice(), ["version = 3" | "version = 4"]) {
        return Err(Stop::UnsupportedTask);
    }
    let mut local = BTreeMap::new();
    let mut external = std::collections::BTreeSet::new();
    for record in records {
        let mut lines = record.trim().lines().map(str::trim);
        let name = lines
            .next()
            .and_then(|s| s.strip_prefix("name = \""))
            .and_then(|s| s.strip_suffix('"'))
            .filter(|name| identifier(name))
            .ok_or(Stop::UnsupportedTask)?;
        if !lines
            .next()
            .is_some_and(|line| line.starts_with("version = \""))
        {
            return Err(Stop::UnsupportedTask);
        }
        let mut deps = Vec::new();
        match lines.next() {
            Some(source) if source.starts_with("source = \"") => {
                external.insert(name);
                continue;
            }
            None => {}
            Some("dependencies = [") => {
                loop {
                    let line = lines.next().ok_or(Stop::UnsupportedTask)?;
                    if line == "]" {
                        break;
                    }
                    let dep = line
                        .strip_prefix('"')
                        .and_then(|s| s.strip_suffix("\","))
                        .and_then(|s| s.split_ascii_whitespace().next())
                        .filter(|dep| identifier(dep))
                        .ok_or(Stop::UnsupportedTask)?;
                    deps.push(dep);
                }
                if lines.next().is_some() {
                    return Err(Stop::UnsupportedTask);
                }
            }
            _ => return Err(Stop::UnsupportedTask),
        }
        if local.len() >= MAX_PACKAGES || local.insert(name, deps).is_some() {
            return Err(Stop::UnsupportedTask);
        }
    }
    if local.keys().any(|name| external.contains(name))
        || local
            .values()
            .flatten()
            .any(|dep| !local.contains_key(dep) && !external.contains(dep))
    {
        return Err(Stop::UnsupportedTask);
    }
    Ok(local)
}

fn schedule(nodes: &[Vec<usize>], changed: usize) -> Result<Vec<Vec<usize>>, Stop> {
    let mut pending = vec![false; nodes.len()];
    let mut stack = vec![changed];
    while let Some(node) = stack.pop() {
        if std::mem::replace(&mut pending[node], true) {
            continue;
        }
        for (index, deps) in nodes.iter().enumerate() {
            if deps.contains(&node) {
                stack.push(index);
            }
        }
    }
    let mut waves = Vec::new();
    while pending.contains(&true) {
        let ready = nodes
            .iter()
            .enumerate()
            .filter_map(|(i, deps)| (pending[i] && !deps.iter().any(|&d| pending[d])).then_some(i))
            .collect::<Vec<_>>();
        if ready.is_empty() {
            return Err(Stop::UnsupportedTask);
        }
        for &i in &ready {
            pending[i] = false;
        }
        waves.push(ready);
    }
    Ok(waves)
}
