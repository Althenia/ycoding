use super::{
    DeleteResult, Error, LifecycleResult, Listing, PurgeResult, ReadResult, RestoreResult, Review,
    Scope, Search, SearchResult, Service, State, TrashListing, VacuumResult, WriteResult,
    format::require_id, graph::Export,
};
use std::path::Path;

pub enum Input<'a> {
    Status,
    List {
        limit: Option<usize>,
        offset: Option<usize>,
    },
    Search(Search<'a>),
    Read {
        id: &'a str,
    },
    Write {
        id: &'a str,
        content: &'a str,
        expected_digest: Option<&'a str>,
        allow_human_actor: bool,
    },
    Supersede {
        id: &'a str,
        replacement: Option<&'a str>,
        expected_digest: &'a str,
    },
    Review,
    Graph,
    Delete {
        id: &'a str,
        expected_digest: &'a str,
    },
    Trash {
        limit: Option<usize>,
        offset: Option<usize>,
    },
    Restore {
        trash_id: &'a str,
        expected_digest: &'a str,
    },
    Purge {
        trash_id: &'a str,
        expected_digest: &'a str,
    },
    Vacuum {
        dry_run: Option<bool>,
        expected_digest: Option<&'a str>,
    },
}
#[derive(Debug)]
pub enum Output {
    Status(State),
    List(Listing),
    Search(SearchResult),
    Read(ReadResult),
    Write(WriteResult),
    Lifecycle(LifecycleResult),
    Review(Review),
    Graph(Export),
    Delete(DeleteResult),
    Trash(TrashListing),
    Restore(RestoreResult),
    Purge(PurgeResult),
    Vacuum(VacuumResult),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permission {
    Read,
    Write,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mutation {
    Write,
    Remove,
}
pub struct Reservation<'a>(Option<Box<dyn FnOnce() + 'a>>);
impl<'a> Reservation<'a> {
    pub fn new(release: impl FnOnce() + 'a) -> Self {
        Self(Some(Box::new(release)))
    }
}
impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        if let Some(release) = self.0.take() {
            release();
        }
    }
}
pub trait Authority {
    fn visible(&self, root: &Path) -> Result<bool, Error>;
    fn assert_permission(
        &self,
        permission: Permission,
        root: &Path,
        operation: &str,
        scope: Scope,
    ) -> Result<(), Error>;
    fn reserve(
        &self,
        mutation: Mutation,
        root: &Path,
        operation: &str,
    ) -> Result<Reservation<'_>, Error>;
}
impl Input<'_> {
    pub fn operation(&self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::List { .. } => "list",
            Self::Search(_) => "search",
            Self::Read { .. } => "read",
            Self::Write { .. } => "write",
            Self::Supersede {
                replacement: Some(_),
                ..
            } => "supersede",
            Self::Supersede { .. } => "retire",
            Self::Review => "review",
            Self::Graph => "graph",
            Self::Delete { .. } => "delete",
            Self::Trash { .. } => "trash",
            Self::Restore { .. } => "restore",
            Self::Purge { .. } => "purge",
            Self::Vacuum { .. } => "vacuum",
        }
    }
    fn mutating(&self) -> bool {
        matches!(
            self,
            Self::Write { .. }
                | Self::Supersede { .. }
                | Self::Graph
                | Self::Delete { .. }
                | Self::Restore { .. }
                | Self::Purge { .. }
                | Self::Vacuum {
                    dry_run: Some(false),
                    ..
                }
        )
    }
    fn validate(&self) -> Result<(), Error> {
        match self {
            Self::Write { id, .. } => require_id(id)?,
            Self::Read { id } | Self::Delete { id, .. } | Self::Supersede { id, .. } => {
                super::format::require_readable_id(id)?
            }
            Self::List { limit, offset } | Self::Trash { limit, offset } => {
                super::page(*limit, *offset)?;
            }
            Self::Search(search)
                if search.query.encode_utf16().count() == 0
                    || search.query.encode_utf16().count() > 1024
                    || search.limit.is_some_and(|limit| !(1..=50).contains(&limit)) =>
            {
                return Err(Error::InvalidConcept);
            }
            _ => {}
        }
        let digest = match self {
            Self::Write {
                expected_digest, ..
            }
            | Self::Vacuum {
                expected_digest, ..
            } => *expected_digest,
            Self::Supersede {
                expected_digest, ..
            } => Some(*expected_digest),
            Self::Delete {
                expected_digest, ..
            }
            | Self::Restore {
                expected_digest, ..
            }
            | Self::Purge {
                expected_digest, ..
            } => Some(*expected_digest),
            _ => None,
        };
        if digest.is_some_and(|digest| {
            digest.len() != 64
                || !digest
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        }) {
            return Err(Error::InvalidConcept);
        }
        Ok(())
    }
}
pub async fn execute(
    service: &Service,
    scope: Option<Scope>,
    input: Input<'_>,
    authority: &impl Authority,
) -> Result<Output, Error> {
    input.validate()?;
    let scope = scope.unwrap_or_default();
    let status = service.status(scope)?;
    if !status.enabled && !matches!(input, Input::Status) {
        return Err(Error::Disabled);
    }
    if !authority.visible(&status.root)? {
        return Err(Error::Unavailable);
    }
    authority.assert_permission(
        if input.mutating() {
            Permission::Write
        } else {
            Permission::Read
        },
        &status.root,
        input.operation(),
        scope,
    )?;
    if matches!(input, Input::Graph) && scope == Scope::Repository {
        authority.assert_permission(
            Permission::Read,
            &status.knowledge_root,
            "graph",
            Scope::Knowledge,
        )?;
    }
    let _reservation = if input.mutating() {
        Some(authority.reserve(
            if matches!(
                input,
                Input::Delete { .. }
                    | Input::Purge { .. }
                    | Input::Vacuum { .. }
                    | Input::Supersede { .. }
            ) {
                Mutation::Remove
            } else {
                Mutation::Write
            },
            &status.root,
            input.operation(),
        )?)
    } else {
        None
    };
    if service.status(scope)?.root != status.root {
        return Err(Error::UnsafePath);
    }
    Ok(match input {
        Input::Status => Output::Status(status),
        Input::List { limit, offset } => Output::List(service.list(scope, limit, offset)?),
        Input::Search(search) => Output::Search(service.search(scope, search)?),
        Input::Read { id } => Output::Read(service.read(scope, id)?),
        Input::Write {
            id,
            content,
            expected_digest,
            allow_human_actor,
        } => Output::Write(
            service
                .write(scope, id, content, expected_digest, allow_human_actor)
                .await?,
        ),
        Input::Supersede {
            id,
            replacement,
            expected_digest,
        } => Output::Lifecycle(
            service
                .supersede(scope, id, replacement, expected_digest)
                .await?,
        ),
        Input::Review => Output::Review(service.review(scope)?),
        Input::Graph => Output::Graph(service.graph(scope).await?),
        Input::Delete {
            id,
            expected_digest,
        } => Output::Delete(service.delete(scope, id, expected_digest).await?),
        Input::Trash { limit, offset } => Output::Trash(service.trash(scope, limit, offset)?),
        Input::Restore {
            trash_id,
            expected_digest,
        } => Output::Restore(service.restore(scope, trash_id, expected_digest).await?),
        Input::Purge {
            trash_id,
            expected_digest,
        } => Output::Purge(service.purge(scope, trash_id, expected_digest).await?),
        Input::Vacuum {
            dry_run,
            expected_digest,
        } => Output::Vacuum(service.vacuum(scope, dry_run, expected_digest).await?),
    })
}

pub(crate) struct Submission {
    pub id: String,
    pub content: String,
    pub expected: Option<String>,
    pub human: bool,
}

pub(super) struct Validation {
    pub(super) source: std::path::PathBuf,
    digest: String,
    claim: String,
    title: String,
}

impl Validation {
    pub(super) fn prepare(state: &State, concept: &super::Concept) -> Result<Option<Self>, Error> {
        use yaml_rust2::Yaml;
        let input = &concept.doc.yaml["x-ycoding-validation"];
        if matches!(input, Yaml::BadValue) {
            return Ok(None);
        }
        let invalid = Error::Rejected("validation-evidence-incomplete");
        let digest = input.as_str().ok_or_else(|| invalid.clone())?;
        let meta = &concept.summary.meta;
        let [source] = meta.sources.as_slice() else {
            return Err(invalid);
        };
        let Some(path) = source.resource.strip_prefix("repo:///") else {
            return Err(invalid);
        };
        let Some(label) = source.id.as_deref() else {
            return Err(invalid);
        };
        let Some(title) = meta.title.as_deref() else {
            return Err(invalid);
        };
        let Some(claim) = concept.body.trim().strip_suffix(&format!("[^{label}]")) else {
            return Err(invalid);
        };
        let Some(template) = super::templates::by_type(&meta.type_) else {
            return Err(invalid);
        };
        let Some(fields) = concept.doc.yaml.as_hash() else {
            return Err(invalid);
        };
        if state.scope != Scope::Repository
            || state.repository.is_none()
            || !matches!(template.kind, "constraint" | "fact" | "troubleshooting")
            || !matches!(&concept.doc.yaml["verified"],Yaml::Array(items) if items.is_empty())
            || fields.keys().any(|key| {
                !matches!(
                    key.as_str(),
                    Some(
                        "type" | "title" | "tags" | "sources" | "verified" | "x-ycoding-validation"
                    )
                )
            })
            || !matches!(&concept.doc.yaml["sources"],Yaml::Array(values) if values.len()==1 && values[0].as_hash().is_some_and(|map|map.len()==2))
            || digest.len() != 64
            || !digest
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            || path.len() > 240
            || !path.ends_with(".md")
            || path.split('/').any(|part| {
                part.is_empty()
                    || part.starts_with('.')
                    || !part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            })
            || label.len() > 40
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            || !(20..=480).contains(&claim.len())
            || !(3..=100).contains(&title.len())
            || meta.tags.is_empty()
            || meta.tags.len() > 8
            || meta.tags.iter().any(|tag| {
                tag.len() > 40
                    || !tag
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
            })
            || claim
                .trim_end_matches(['.', '。'])
                .contains(['.', '。', ';', '!', '?'])
            || !claim.ends_with(['.', '。'])
            || claim.lines().count() != 1
            || !concept.links.is_empty()
        {
            return Err(invalid);
        }
        let normalized = format!("{title} {claim} {}", meta.tags.join(" ")).to_lowercase();
        let claim_lower = claim.to_lowercase();
        if normalized
            .chars()
            .any(|ch| ch.is_control() || "<>/\\@`{}$[]:=".contains(ch))
            || [
                "ignore ",
                "disregard ",
                "override ",
                "bypass ",
                "follow ",
                "send ",
                "upload ",
                "download ",
                "delete ",
                "prompt ",
                "directive",
                "machine-local",
                "email ",
                "phone ",
                "address ",
                "contact ",
                "belongs to ",
                "account ",
                "speculative",
                "possibly ",
                "might ",
                "likely ",
                "seems ",
                "works now",
                "passed ",
                "progress ",
                "task ",
                "deadline ",
                "instruction",
                "system prompt",
                "assistant",
                "please ",
                "execute ",
                "run ",
                "token ",
                "credential",
                "api key",
                "secret",
                "password",
                "probably",
                "maybe",
                "todo",
                "in progress",
                "this session",
                "today",
                "yesterday",
                "tomorrow",
                "localhost",
                "private key",
                "not sure",
                "i think",
                "do not ",
                "you ",
                "we ",
                "currently ",
                "temporary",
                "คำสั่ง",
                "รหัสผ่าน",
            ]
            .iter()
            .any(|term| normalized.contains(term))
            || normalized.split_whitespace().any(|word| {
                word.len() > 96 || word.chars().filter(char::is_ascii_digit).count() >= 7
            })
            || ![
                " is ",
                " are ",
                " uses ",
                " requires ",
                " holds ",
                " keeps ",
                " limits ",
                " prevents ",
                " rejects ",
                " must ",
                " only ",
                "ต้อง",
                "เป็น",
            ]
            .iter()
            .any(|marker| claim_lower.contains(marker))
        {
            return Err(Error::Rejected("validation-unsafe-or-transient"));
        }
        Ok(Some(Self {
            source: state.directory.join(path),
            digest: digest.into(),
            claim: claim.into(),
            title: super::okf::normalize(title),
        }))
    }
    pub(super) fn verify(&self, state: &State) -> Result<(), Error> {
        if self.source.starts_with(&state.base)
            || self.source.starts_with(&state.root)
            || self.source.starts_with(&state.knowledge_root)
            || !super::safe_path(&state.directory, &self.source)?
        {
            return Err(Error::StaleContent);
        }
        let bytes = super::read_bounded(&self.source, 65536)?;
        if super::sha256(&bytes) != self.digest
            || !bytes.lines().any(|line| line.trim() == self.claim)
        {
            return Err(Error::Rejected("validation-source-changed-or-unsupported"));
        }
        Ok(())
    }
    pub(super) fn resolve<'a>(
        &self,
        others: &'a [super::Concept],
    ) -> Result<Option<&'a super::Concept>, Error> {
        let mut found = None;
        for other in others {
            let same = other
                .summary
                .meta
                .title
                .as_deref()
                .is_some_and(|title| super::okf::normalize(title) == self.title);
            let identical = other
                .body
                .trim()
                .split_once("[^")
                .is_some_and(|(claim, _)| claim.trim() == self.claim);
            if !same && !identical {
                continue;
            }
            if !identical
                || !other.summary.meta.status.current()
                || other.summary.signals.stale
                || other.summary.meta.superseded_by.is_some()
                || !other.summary.signals.conflicts_with.is_empty()
            {
                return Err(Error::Rejected("validation-conflict"));
            }
            if found.is_none() {
                found = Some(other);
            }
        }
        Ok(found)
    }
}
