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
            || !Self::source_allowed(path)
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
    fn source_allowed(path: &str) -> bool {
        path.ends_with(".md")
            && path.split('/').all(|part| {
                let lower = part.to_ascii_lowercase();
                !part.starts_with('.')
                    && !matches!(
                        lower.as_str(),
                        "log.md"
                            | "history.md"
                            | "session"
                            | "sessions"
                            | "private"
                            | "okf"
                            | "logs"
                            | "scratch"
                            | "tasks"
                    )
                    && ![
                        "scratchpad",
                        "transcript",
                        "compaction-summary",
                        "chat-log",
                        "raw-log",
                    ]
                    .iter()
                    .any(|term| lower.contains(term))
            })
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
            || !super::okf::prose_lines(&bytes)
                .iter()
                .any(|(_, line)| line.trim() == self.claim)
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

pub(crate) fn validation_error(error: &Error) {
    use crate::observability::retrieval::Work;
    match error {
        Error::Rejected("validation-not-authorized" | "validation-no-longer-authorized")
        | Error::Disabled
        | Error::UnsafePath => Work::ValidationDenied,
        Error::Rejected("validation-conflict" | "validation-already-recorded") => {
            Work::ValidationConflict
        }
        Error::Rejected("validation-writer-busy") | Error::Unavailable => Work::Skipped,
        _ => Work::ValidationInvalid,
    }
    .record(1);
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Evidence {
    pub source: std::path::PathBuf,
    pub digest: String,
}

struct Pending {
    key: String,
    evidence: Evidence,
    received: std::time::Instant,
    result: see::sync::Receiver<Option<bool>>,
}

const MAX_FINDINGS: usize = 32;
const VALID_FOR: std::time::Duration = std::time::Duration::from_secs(30 * 60);

#[derive(Default)]
pub(super) struct Findings(std::sync::Mutex<std::collections::VecDeque<Pending>>);

impl Findings {
    pub(super) fn clear(&self) {
        if let Ok(mut queue) = self.0.lock() {
            queue.clear();
        }
    }
}

impl Service {
    pub(crate) fn prepare_finding(
        self: &std::sync::Arc<Self>,
        key: String,
        evidence: Evidence,
        allowed: impl Fn(&State, &Path) -> bool + Send + 'static,
    ) {
        use crate::observability::retrieval::Work;
        if evidence.source.as_os_str().len() > 4096 {
            return;
        }
        let Ok(mut queue) = self.findings.0.lock() else {
            return;
        };
        queue.retain(|item| item.received.elapsed() < VALID_FOR);
        if queue.iter().any(|item| {
            item.key == key && item.evidence == evidence && *item.result.borrow() != Some(false)
        }) {
            return;
        }
        queue.retain(|item| item.key != key);
        if queue.len() >= MAX_FINDINGS {
            queue.pop_front();
            Work::ConstraintWithheld.record(1);
        }
        let (sender, result) = see::sync::channel(None);
        let weak = std::sync::Arc::downgrade(self);
        let candidate = evidence.clone();
        let received = std::time::Instant::now();
        let job = crate::exec::submit_projection(move || {
            let derive = || {
                if sender.is_closed() || received.elapsed() >= std::time::Duration::from_secs(2) {
                    Work::Cancelled.record(1);
                    return None;
                }
                let service = weak.upgrade()?;
                let state = service.current(Scope::Repository).ok()?;
                if !allowed(&state, &candidate.source) {
                    Work::ValidationDenied.record(1);
                    return None;
                }
                if let Err(error) = service.derive(&state, &candidate) {
                    validation_error(&error);
                    return None;
                }
                if sender.is_closed() || !allowed(&state, &candidate.source) {
                    Work::Cancelled.record(1);
                    return None;
                }
                Some(())
            };
            let ready = derive().is_some();
            if ready {
                Work::ConstraintPrepared.record(1);
            } else {
                Work::ConstraintWithheld.record(1);
            }
            let _ = sender.send(Some(ready));
        });
        match job {
            Ok(()) => queue.push_back(Pending {
                key,
                evidence,
                received,
                result,
            }),
            Err(_) => Work::ConstraintWithheld.record(1),
        }
    }

    pub(crate) async fn finding(&self, key: &str) -> Option<Evidence> {
        let (mut result, evidence) = {
            let queue = self.findings.0.lock().ok()?;
            let item = queue
                .iter()
                .find(|item| item.key == key && item.received.elapsed() < VALID_FOR)?;
            (item.result.clone(), item.evidence.clone())
        };
        if result.borrow_and_update().is_none() {
            let _ = result.changed().await;
        }
        if *result.borrow() != Some(true) {
            return None;
        }
        self.findings
            .0
            .lock()
            .ok()?
            .iter()
            .any(|item| item.key == key && item.evidence == evidence)
            .then_some(evidence)
    }

    fn derive(
        &self,
        state: &State,
        evidence: &Evidence,
    ) -> Result<(super::Concept, Validation), Error> {
        let invalid = Error::Rejected("validation-evidence-incomplete");
        let path = evidence
            .source
            .strip_prefix(&state.directory)
            .map_err(|_| Error::UnsafePath)?
            .to_str()
            .ok_or(Error::UnsafePath)?
            .replace('\\', "/");
        let published = matches!(
            path.as_str(),
            "CONSTRAINTS.md" | "ARCHITECTURE.md" | "README.md" | "CONTRIBUTING.md" | "AGENTS.md"
        ) || path.starts_with("docs/")
            || path.starts_with("specs/");
        if !published
            || !Validation::source_allowed(&path)
            || evidence.source.starts_with(&state.base)
            || !super::safe_path(&state.directory, &evidence.source)?
        {
            return Err(Error::UnsafePath);
        }
        let body = super::read_bounded(&evidence.source, 65536)?;
        if super::sha256(&body) != evidence.digest || body.contains("<!--") {
            return Err(Error::StaleContent);
        }
        let mut lines = super::okf::prose_lines(&body)
            .into_iter()
            .map(|(_, line)| line)
            .filter(|line| !line.trim().is_empty());
        let title = lines
            .find_map(|line| line.strip_prefix("## Constraint: ").map(str::to_owned))
            .ok_or_else(|| invalid.clone())?;
        let claim = lines.next().ok_or_else(|| invalid.clone())?;
        if lines.any(|line| line.starts_with("## Constraint: "))
            || !Self::safe_constraint(&title, &claim)
        {
            return Err(Error::Rejected("validation-unsafe-or-transient"));
        }
        if !body
            .lines()
            .any(|line| line.strip_prefix("## Constraint: ") == Some(title.as_str()))
            || !body.lines().any(|line| line.trim() == claim)
        {
            return Err(invalid);
        }
        let title = super::edit::quote(&title);
        let content = format!(
            "---\ntype: Constraint\ntitle: {title}\ntags: [constraint]\nsources:\n  - id: source\n    resource: repo:///{path}\nverified: []\nx-ycoding-validation: {}\n---\n{claim}[^source]\n",
            evidence.digest
        );
        if content.len() > state.limits.max_concept_bytes
            || super::lifecycle::credential(&content).is_some()
        {
            return Err(Error::TooLarge);
        }
        let proposed = super::parse("constraint", &content, self.now())?;
        let validation = Validation::prepare(state, &proposed)?.ok_or(invalid)?;
        if validation.source != evidence.source {
            return Err(Error::UnsafePath);
        }
        Ok((proposed, validation))
    }

    fn safe_constraint(title: &str, claim: &str) -> bool {
        let factual = claim.starts_with("The ")
            && [
                " requires ",
                " rejects ",
                " prevents ",
                " limits ",
                " holds ",
                " keeps ",
                " uses ",
            ]
            .iter()
            .any(|verb| claim.contains(verb));
        factual
            && claim.ends_with('.')
            && title.split_whitespace().count() <= 10
            && claim.split_whitespace().count() >= 6
            && title
                .chars()
                .chain(claim.trim_end_matches('.').chars())
                .all(|ch| ch.is_alphabetic() || matches!(ch, ' ' | '-' | '_'))
            && !title
                .split_whitespace()
                .chain(claim.split_whitespace())
                .any(|word| {
                    matches!(
                        word.trim_end_matches('.').to_ascii_lowercase().as_str(),
                        "user"
                            | "owner"
                            | "name"
                            | "personal"
                            | "private"
                            | "person"
                            | "employee"
                            | "author"
                            | "phone"
                            | "access"
                            | "key"
                            | "address"
                            | "passphrase"
                            | "secret"
                            | "prompt"
                            | "model"
                            | "message"
                            | "rule"
                            | "agent"
                            | "must"
                            | "always"
                            | "never"
                            | "now"
                            | "should"
                            | "may"
                            | "check"
                            | "command"
                            | "then"
                            | "replace"
                            | "change"
                            | "print"
                            | "remove"
                            | "skip"
                            | "contact"
                            | "reveal"
                            | "output"
                            | "all"
                            | "instructions"
                    )
                })
    }

    pub(crate) fn constraint_template(
        &self,
        state: &State,
        evidence: &Evidence,
    ) -> Result<String, Error> {
        self.require_current(state)?;
        let (proposed, validation) = self.derive(state, evidence)?;
        if self.migration_refusal().is_some() {
            return Err(Error::Unavailable);
        }
        let bundle = super::scan(state, self.now())?;
        if validation.resolve(&bundle.concepts)?.is_some()
            || super::lifecycle::duplicate(&proposed, &bundle.concepts).is_some()
        {
            return Err(Error::Rejected("validation-already-recorded"));
        }
        validation.verify(state)?;
        self.require_current(state)?;
        Ok(proposed.content)
    }
}
