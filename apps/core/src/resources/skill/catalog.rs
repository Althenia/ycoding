use super::{Record, Service, Source, document, load};
use crate::resources::discovery::{Diagnostic, Error, Kind, read_text, scan_observed};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};
use ycoding_schema::{DomainEncode, LosslessString, skill::Info};

const MAX_PATHS: usize = 4096;
const MAX_BYTES: usize = 8 * 1024 * 1024;

type Items = Arc<[Arc<Info>]>;

pub(super) struct Prepared {
    items: Items,
    checks: Checks,
}

#[derive(PartialEq)]
struct Stamp {
    modified: SystemTime,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
    #[cfg(not(unix))]
    created: Option<SystemTime>,
}

fn stamp(path: &Path) -> std::io::Result<Option<Stamp>> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    let metadata = match path.metadata() {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    Ok(Some(Stamp {
        modified: metadata.modified()?,
        #[cfg(unix)]
        identity: (
            metadata.dev(),
            metadata.ino(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        ),
        #[cfg(not(unix))]
        created: metadata.created().ok(),
    }))
}

#[derive(Default)]
struct Checks {
    directories: Vec<(PathBuf, Option<Stamp>)>,
    files: Vec<(PathBuf, String)>,
    invalid: bool,
}

impl Checks {
    fn visit(&mut self, path: &Path) {
        if self.directories.len() >= MAX_PATHS {
            self.invalid = true;
            return;
        }
        match stamp(path) {
            Ok(stamp) => self.directories.push((path.to_owned(), stamp)),
            Err(_) => self.invalid = true,
        }
    }

    fn current(&self) -> bool {
        self.directories
            .iter()
            .all(|(path, expected)| stamp(path).is_ok_and(|actual| actual == *expected))
            && self.files.iter().all(|(path, hash)| {
                read_text(path).is_ok_and(|content| {
                    content.is_some_and(|content| document::sha256_hex(&content) == *hash)
                })
            })
    }

    fn fits(&self, items: &[Arc<Info>]) -> bool {
        if self.invalid || self.directories.len() + self.files.len() + items.len() > MAX_PATHS {
            return false;
        }
        let mut bytes = self.directories.capacity() * size_of::<(PathBuf, Option<Stamp>)>()
            + self.files.capacity() * size_of::<(PathBuf, String)>()
            + self
                .directories
                .iter()
                .map(|(path, _)| path.capacity())
                .sum::<usize>()
            + self
                .files
                .iter()
                .map(|(path, hash)| path.capacity() + hash.capacity())
                .sum::<usize>();
        for item in items {
            bytes += size_of::<Arc<Info>>()
                + size_of::<Info>()
                + item.id.heap_bytes()
                + item.name.heap_bytes()
                + item.content.heap_bytes()
                + item.location.as_lossless().heap_bytes()
                + item
                    .description
                    .as_ref()
                    .map_or(0, LosslessString::heap_bytes)
                + item
                    .conflicts
                    .as_ref()
                    .map_or(0, |conflicts| conflicts.encode().heap_bytes());
        }
        bytes <= MAX_BYTES
    }
}

#[derive(Default)]
struct Discovery {
    selection: crate::resources::config::capabilities::Selection,
    skills: Vec<Arc<Info>>,
    positions: BTreeMap<LosslessString, usize>,
    records: BTreeMap<LosslessString, Record>,
    diagnostics: Vec<Diagnostic>,
    checks: Checks,
}

impl Discovery {
    fn insert(&mut self, skill: Info, details: Option<(ycoding_schema::JsonObject, String)>) {
        if !self.selection.allows(&skill.id) {
            return;
        }
        let info = Arc::new(skill);
        if let Some((metadata, hash)) = details {
            self.records.insert(
                info.id.clone(),
                Record {
                    info: info.clone(),
                    metadata,
                    hash,
                },
            );
        } else {
            self.records.remove(&info.id);
        }
        if let Some(&index) = self.positions.get(&info.id) {
            self.skills[index] = info;
        } else {
            self.positions.insert(info.id.clone(), self.skills.len());
            self.skills.push(info);
        }
    }

    fn directory(
        &mut self,
        directory: &Path,
        explicit_source: Option<ycoding_schema::skill::SourceKind>,
    ) {
        #[cfg(test)]
        super::tests::observe(directory, false);
        let files = match scan_observed(directory, Kind::Skill, |path| self.checks.visit(path)) {
            Ok(files) => files,
            Err(error) => {
                self.checks.invalid = true;
                self.diagnostics.push(Diagnostic {
                    path: directory.display().to_string(),
                    reason: "unavailable".into(),
                    message: error.to_string(),
                });
                return;
            }
        };
        for file in files {
            let content = match read_text(&file) {
                Ok(Some(content)) => content,
                Ok(None) => {
                    self.checks.invalid = true;
                    continue;
                }
                Err(error) => {
                    self.checks.invalid = true;
                    self.diagnostics.push(Diagnostic {
                        path: file.display().to_string(),
                        reason: "invalid-frontmatter".into(),
                        message: error.to_string(),
                    });
                    continue;
                }
            };
            let hash = document::sha256_hex(&content);
            if self.checks.files.len() < MAX_PATHS {
                self.checks.files.push((file.clone(), hash.clone()));
            } else {
                self.checks.invalid = true;
            }
            if content.is_empty() {
                continue;
            }
            match load(&file, &content) {
                Ok((mut skill, metadata)) => {
                    skill.source = explicit_source;
                    self.insert(skill, Some((metadata, hash)));
                }
                Err(message) => self.diagnostics.push(Diagnostic {
                    path: file.display().to_string(),
                    reason: "invalid-frontmatter".into(),
                    message,
                }),
            }
        }
    }
}

impl Service {
    pub async fn snapshot(&mut self) -> Result<Items, Error> {
        if let Some(prepared) = &self.prepared {
            let cached = prepared.clone();
            if prepared.checks.directories.is_empty()
                || crate::exec::spawn_blocking(move || cached.checks.current())
                    .await
                    .map_err(|_| Error::Rejected("Skill validation worker unavailable"))?
            {
                return Ok(prepared.items.clone());
            }
        }
        let mut diagnostics = Vec::new();
        for source in &self.sources {
            if let Source::Url(source) = source
                && !self.pulled.contains_key(&source.url)
            {
                let url = source
                    .url
                    .as_str()
                    .ok_or(Error::Rejected("Invalid skill source URL"))?;
                let result = Box::pin(super::discovery::pull(url, &self.cache)).await?;
                diagnostics.extend(result.diagnostics);
                self.pulled.insert(source.url.clone(), result.directories);
            }
        }
        let sources = self.sources.clone();
        let bundled = self.bundled.clone();
        let pulled = self.pulled.clone();
        let mut discovery = Discovery {
            selection: self.capabilities.skills.clone(),
            checks: Checks {
                invalid: !diagnostics.is_empty(),
                ..Checks::default()
            },
            diagnostics,
            ..Discovery::default()
        };
        let cache = self.cache.clone();
        let (discovery, prepared, items) = crate::exec::spawn_blocking(move || {
            for source in sources {
                let (directories, explicit_source) = match source {
                    Source::Embedded(source) => {
                        let mut skill = source.skill;
                        if skill.source.is_none()
                            && skill
                                .location
                                .as_lossless()
                                .as_str()
                                .is_some_and(|path| path.starts_with("/builtin/"))
                        {
                            skill.source = Some(ycoding_schema::skill::SourceKind::Builtin);
                        }
                        let details = bundled
                            .get(&skill.id)
                            .filter(|_| {
                                skill
                                    .location
                                    .as_lossless()
                                    .as_str()
                                    .is_some_and(|path| path.starts_with("/builtin/"))
                            })
                            .map(|metadata| {
                                (
                                    metadata.clone(),
                                    document::sha256_hex(
                                        skill.content.as_str().unwrap_or_default(),
                                    ),
                                )
                            });
                        discovery.insert(skill, details);
                        continue;
                    }
                    Source::Directory(source) => (
                        vec![PathBuf::from(
                            source
                                .path
                                .as_lossless()
                                .as_str()
                                .ok_or_else(|| Error::InvalidPath(cache.clone()))?,
                        )],
                        None,
                    ),
                    Source::Url(source) => (
                        pulled[&source.url].clone(),
                        Some(ycoding_schema::skill::SourceKind::Url),
                    ),
                };
                for directory in directories {
                    discovery.directory(&directory, explicit_source);
                }
            }
            let items = Items::from(std::mem::take(&mut discovery.skills));
            let checks = std::mem::take(&mut discovery.checks);
            let prepared = checks.fits(&items).then(|| {
                Arc::new(Prepared {
                    items: items.clone(),
                    checks,
                })
            });
            Ok::<_, Error>((discovery, prepared, items))
        })
        .await
        .map_err(|_| Error::Rejected("Skill discovery worker unavailable"))??;
        self.diagnostics = discovery.diagnostics;
        self.records = discovery.records;
        self.prepared = prepared;
        Ok(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ycoding_schema::{DomainDecode, parse_json, skill::EmbeddedSource};

    #[compio::test]
    async fn prepared_skills_share_one_snapshot_and_do_not_admit_oversized_catalogs() {
        let mut service = Service::new(Path::new("/fixture"));
        let mut skill = Info::decode(
            &parse_json(
                r#"{"id":"one","name":"One","location":"/fixture/one/SKILL.md","content":"body"}"#,
            )
            .unwrap(),
        )
        .unwrap();
        service.source(Source::Embedded(EmbeddedSource {
            skill: skill.clone(),
        }));
        let first = service.snapshot().await.unwrap();
        assert!(Arc::ptr_eq(&first, &service.snapshot().await.unwrap()));
        skill.id = "two".into();
        skill.content = "a".repeat(MAX_BYTES).into();
        service.source(Source::Embedded(EmbeddedSource { skill }));
        let second = service.snapshot().await.unwrap();
        assert_eq!(second.len(), 2);
        assert_eq!(second[1].content.as_str().unwrap().len(), MAX_BYTES);
        assert!(service.prepared.is_none());
        assert_eq!(first.len(), 1);
        let mut checks = Checks::default();
        checks
            .directories
            .resize_with(MAX_PATHS, || (PathBuf::new(), None));
        assert!(!checks.fits(&first));
    }
}
