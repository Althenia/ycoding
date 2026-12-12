use super::Error;
use serde::Deserialize;
use std::{collections::BTreeSet, fs, io::Read, path::Path};

const MAX_BYTES: u64 = 256 * 1024;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Approvals {
    schema_version: u32,
    resources: Vec<ResourceApproval>,
    plugins: Vec<PluginApproval>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    User,
    Repository,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ResourceApproval {
    repository_id: String,
    scope: Scope,
    path: String,
    before_sha256: String,
    after_sha256: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PluginApproval {
    identity: String,
    api_version: u32,
    binary_sha256: String,
    capabilities: Vec<String>,
}

impl Approvals {
    pub fn read(state: &Path) -> Result<Self, Error> {
        let directory = state.join("harness");
        let path = directory.join("approvals.json");
        let invalid =
            || Error::Invalid(format!("invalid operator approvals at {}", path.display()));
        let unavailable = |error: std::io::Error| {
            Error::Unavailable(format!("operator approvals at {}: {error}", path.display()))
        };
        let directory = match fs::symlink_metadata(directory) {
            Ok(metadata) if metadata.is_dir() && operator_owned(&metadata) => metadata,
            Ok(_) => return Err(invalid()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(unavailable(error)),
        };
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let file = match options.open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(unavailable(error)),
        };
        let metadata = file.metadata().map_err(&unavailable)?;
        if !metadata.is_file() || !operator_owned(&metadata) || !same_owner(&directory, &metadata) {
            return Err(invalid());
        }
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(unavailable)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(invalid());
        }
        let approvals: Self = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if !approvals.valid() {
            return Err(invalid());
        }
        Ok(approvals)
    }

    fn valid(&self) -> bool {
        let mut resources = BTreeSet::new();
        let mut plugins = BTreeSet::new();
        self.schema_version == 1
            && self.resources.iter().all(|entry| {
                entry
                    .repository_id
                    .strip_prefix("repo_")
                    .is_some_and(digest)
                    && resource(&entry.path)
                    && digest(&entry.before_sha256)
                    && digest(&entry.after_sha256)
                    && entry.before_sha256 != entry.after_sha256
                    && resources.insert((
                        &entry.repository_id,
                        entry.scope,
                        &entry.path,
                        &entry.before_sha256,
                        &entry.after_sha256,
                    ))
            })
            && self.plugins.iter().all(|entry| {
                identifier(&entry.identity)
                    && entry.api_version > 0
                    && digest(&entry.binary_sha256)
                    && entry.capabilities.iter().all(|value| identifier(value))
                    && entry.capabilities.iter().collect::<BTreeSet<_>>().len()
                        == entry.capabilities.len()
                    && plugins.insert((&entry.identity, entry.api_version, &entry.binary_sha256))
            })
    }

    pub fn permits_resource(
        &self,
        repository: &str,
        scope: Scope,
        path: &str,
        before: &[u8],
        after: &[u8],
    ) -> bool {
        let before = crate::resources::memory::format::sha256(before);
        let after = crate::resources::memory::format::sha256(after);
        self.resources.iter().any(|entry| {
            entry.repository_id == repository
                && entry.scope == scope
                && entry.path == path
                && entry.before_sha256 == before
                && entry.after_sha256 == after
        })
    }

    pub fn permits_plugin(
        &self,
        identity: &str,
        api_version: u32,
        binary: &[u8],
        capabilities: &BTreeSet<String>,
    ) -> bool {
        let binary = crate::resources::memory::format::sha256(binary);
        self.plugins.iter().any(|entry| {
            entry.identity == identity
                && entry.api_version == api_version
                && entry.binary_sha256 == binary
                && entry.capabilities.len() == capabilities.len()
                && entry
                    .capabilities
                    .iter()
                    .all(|capability| capabilities.contains(capability))
        })
    }
}

fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_'))
}

fn resource(path: &str) -> bool {
    if path == "AGENTS.md" {
        return true;
    }
    let Some((kind, name)) = path.split_once('/') else {
        return false;
    };
    matches!(kind, "prompts" | "agents" | "skills" | "commands")
        && (name.ends_with(".md") || (kind == "prompts" && name.ends_with(".txt")))
        && name
            .split('/')
            .all(|part| identifier(part) && !part.starts_with('.'))
}

#[cfg(unix)]
pub(super) fn operator_owned(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    metadata.uid() == unsafe { libc::geteuid() } && metadata.mode() & 0o022 == 0
}

#[cfg(not(unix))]
pub(super) fn operator_owned(_: &fs::Metadata) -> bool {
    false
}

#[cfg(unix)]
fn same_owner(left: &fs::Metadata, right: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    left.uid() == right.uid()
}

#[cfg(not(unix))]
fn same_owner(_: &fs::Metadata, _: &fs::Metadata) -> bool {
    false
}

#[cfg(all(test, unix))]
mod tests {
    use super::{Approvals, Scope};
    use crate::resources::memory::format::sha256;
    use serde_json::json;
    use std::fs;

    #[test]
    fn shared_operator_file_binds_exact_resource_and_plugin_bytes() {
        let state =
            std::env::temp_dir().join(format!("ycoding-operator-test-{}", std::process::id()));
        fs::create_dir_all(state.join("harness")).unwrap();
        let file = state.join("harness/approvals.json");
        let repo = format!("repo_{}", "a".repeat(64));
        let capabilities = ["session.read".to_owned()].into_iter().collect();
        assert!(!Approvals::read(&state).unwrap().permits_plugin(
            "fixture",
            1,
            b"binary",
            &capabilities
        ));
        let body = json!({
            "schemaVersion": 1,
            "resources": [{
                "repositoryId": repo, "scope": "user", "path": "AGENTS.md",
                "beforeSha256": sha256(b"old"), "afterSha256": sha256(b"new")
            }],
            "plugins": [{
                "identity": "fixture", "apiVersion": 1, "binarySha256": sha256(b"binary"),
                "capabilities": ["session.read"]
            }]
        });
        fs::write(&file, body.to_string()).unwrap();
        let approvals = Approvals::read(&state).unwrap();
        assert!(approvals.permits_resource(&repo, Scope::User, "AGENTS.md", b"old", b"new"));
        assert!(!approvals.permits_resource(&repo, Scope::Repository, "AGENTS.md", b"old", b"new"));
        assert!(!approvals.permits_resource(&repo, Scope::User, "AGENTS.md", b"edited", b"new"));
        assert!(approvals.permits_plugin("fixture", 1, b"binary", &capabilities));
        assert!(!approvals.permits_plugin("fixture", 1, b"changed", &capabilities));
        assert!(!approvals.permits_plugin("fixture", 1, b"binary", &Default::default()));

        let mut malformed = body;
        malformed["resources"][0]["path"] = json!("prompts/../approvals.json");
        fs::write(&file, malformed.to_string()).unwrap();
        assert!(Approvals::read(&state).is_err());
        fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(state.join("missing"), &file).unwrap();
        assert!(Approvals::read(&state).is_err());
        fs::remove_dir_all(state).unwrap();
    }
}
