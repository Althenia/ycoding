use super::{
    Context, Failure, JsonObject, JsonValue, LosslessString, Memory, Scope, ToolFuture, ToolOutput,
    json_string, memory, object, optional_bool, optional_text, output, path, required_digest,
    status_output, text, valid_digest,
};
use crate::{
    exec,
    resources::{
        memory::format::sha256,
        recall::{
            analysis, markdown, provision,
            semantic::{Config, Profile, Semantic},
        },
    },
    session::key,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};
use ycoding_schema::{parse_json, stringify_json, tool_invocation};
use ycoding_store::{
    Client,
    resources::{self, KvTable},
    session::{Document, SessionTable},
};

const KEY: &str = "cue.embedding-profile.v1";
const RESOURCE: &str = "ycoding:kv:cue.embedding-profile.v1";
const MAX_PROOF: u64 = 2 * 1024 * 1024;
const DAY_MS: i64 = 86_400_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileRefusal {
    InvalidInput,
    Denied,
    Stale,
    Cancelled,
    Unavailable,
    NotReady,
}

use ProfileRefusal::{Cancelled, Denied, InvalidInput, NotReady, Stale, Unavailable};
type Result<T> = std::result::Result<T, ProfileRefusal>;

impl ProfileRefusal {
    pub fn code(self) -> &'static str {
        match self {
            InvalidInput => "invalid_input",
            Denied => "denied",
            Stale => "stale",
            Cancelled => "cancelled",
            Unavailable => "unavailable",
            NotReady => "not_ready",
        }
    }

    pub fn classify(failure: &Failure) -> Self {
        match failure {
            Failure::Cancelled => Cancelled,
            Failure::Defect(_) => Unavailable,
            Failure::Tool { message, .. } => [InvalidInput, Denied, Stale, NotReady]
                .into_iter()
                .find(|reason| reason.code() == message)
                .unwrap_or(Unavailable),
        }
    }

    fn failure(self) -> Failure {
        if self == Cancelled {
            Failure::Cancelled
        } else {
            Failure::message(self.code())
        }
    }

    fn policy(error: Failure) -> Self {
        if matches!(error, Failure::Cancelled) {
            Cancelled
        } else {
            Denied
        }
    }
}

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq, Serialize, Deserialize)]
enum Model {
    #[default]
    #[serde(rename = "BAAI/bge-small-en-v1.5")]
    Bge,
    #[serde(rename = "intfloat/multilingual-e5-small")]
    Multilingual,
}

impl Model {
    fn recipe(self) -> (Profile, provision::Pin) {
        match self {
            Self::Bge => (Profile::BGE_SMALL, provision::BGE_SMALL),
            Self::Multilingual => (
                Profile::MULTILINGUAL_E5_SMALL,
                provision::MULTILINGUAL_E5_SMALL,
            ),
        }
    }

    fn id(self) -> &'static str {
        self.recipe().0.model_id
    }

    fn open(self, data: &Path) -> Arc<Semantic> {
        let (profile, pin) = self.recipe();
        let mut config = Config::new(data.join("models"), Some(data.join("recall/vectors.bin")));
        config.pin = pin;
        Semantic::new_with_profile(config, profile)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pair {
    baseline: String,
    candidate: String,
}

impl Pair {
    fn valid(&self) -> bool {
        valid_digest(&self.baseline)
            && valid_digest(&self.candidate)
            && self.candidate != self.baseline
    }

    fn paths(&self, data: &Path) -> [PathBuf; 2] {
        let directory = data.join("recall/proofs");
        [&self.baseline, &self.candidate].map(|digest| directory.join(format!("{digest}.json")))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Status,
    Install,
    Pause,
    Resume,
    Retry,
    Reindex,
    Switch,
    Rollback,
}

pub(super) struct Request {
    action: Action,
    scope: Scope,
    profile: Model,
    expected: Option<String>,
    pair: Option<Pair>,
}

impl Request {
    pub(super) fn decode(input: &JsonValue) -> Result<Self> {
        let fields = object(input).map_err(|_| InvalidInput)?;
        let scope = match optional_text(fields, "scope")
            .map_err(|_| InvalidInput)?
            .as_deref()
        {
            None | Some("repository") => Scope::Repository,
            Some("knowledge") => Scope::Knowledge,
            _ => return Err(InvalidInput),
        };
        let field = |name| text(fields, name).map_err(|_| InvalidInput);
        let action = match field("action")?.as_str() {
            "status" => Action::Status,
            "model-install" => Action::Install,
            "model-pause" => Action::Pause,
            "model-resume" => Action::Resume,
            "model-retry" => Action::Retry,
            "model-reindex" => Action::Reindex,
            "model-switch" => Action::Switch,
            "model-rollback" => Action::Rollback,
            _ => return Err(InvalidInput),
        };
        let mut expected = None;
        let mut pair = None;
        let mut profile = Model::Bge;
        let mut allowed = vec!["action", "scope"];
        if action != Action::Status {
            if optional_bool(fields, "authorized").map_err(|_| InvalidInput)? != Some(true) {
                return Err(InvalidInput);
            }
            allowed.extend(["profile", "authorized"]);
            let id = field("profile")?;
            profile = [Model::Bge, Model::Multilingual]
                .into_iter()
                .find(|model| model.id() == id)
                .ok_or(InvalidInput)?;
            if action != Action::Install {
                expected = Some(required_digest(fields).map_err(|_| InvalidInput)?);
                allowed.push("expectedDigest");
            }
            if action == Action::Switch {
                let reports = Pair {
                    baseline: field("baselineDigest")?,
                    candidate: field("candidateDigest")?,
                };
                if !reports.valid() {
                    return Err(InvalidInput);
                }
                pair = Some(reports);
                allowed.extend(["baselineDigest", "candidateDigest"]);
            }
        }
        if fields
            .iter()
            .any(|(key, _)| !key.as_str().is_some_and(|key| allowed.contains(&key)))
        {
            return Err(InvalidInput);
        }
        Ok(Self {
            action,
            scope,
            profile,
            expected,
            pair,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Generation {
    number: u64,
    space: String,
    scope: String,
    projection: String,
    chunks: u64,
}

#[derive(Clone, Default, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    model: Model,
    generation: Option<Generation>,
    evidence: Option<Pair>,
}

impl Selection {
    fn valid(&self, revision: u64) -> bool {
        self.generation
            .as_ref()
            .map_or(self.model == Model::Bge && self.evidence.is_none(), |g| {
                (1..=revision).contains(&g.number)
                    && valid_digest(&g.space)
                    && valid_digest(&g.scope)
                    && valid_digest(&g.projection)
                    && (1..=50_000).contains(&g.chunks)
                    && (self.model == Model::Bge || self.evidence.is_some())
                    && self.evidence.as_ref().is_none_or(Pair::valid)
            })
    }

    fn open(&self, data: &Path) -> Arc<Semantic> {
        let root = self.model.open(data);
        match &self.generation {
            Some(g) => root.generation(g.number),
            None => root,
        }
    }
}

#[derive(Clone, Default, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Preference {
    revision: u64,
    paused: bool,
    active: Selection,
    previous: Option<Selection>,
    staged: Option<Selection>,
    activation_failed: bool,
}

impl Preference {
    fn read(client: &Client) -> Result<Self> {
        let snapshot = client.snapshot().map_err(|_| Unavailable)?;
        let value = resources::get_kv(&snapshot, &KEY.into()).map_err(|_| Unavailable)?;
        drop(snapshot);
        let Some(record) = value else {
            return Ok(Self::default());
        };
        let preference: Self =
            serde_json::from_str(&stringify_json(record.value())).map_err(|_| Unavailable)?;
        if preference.revision == 0
            || preference.revision > 9_007_199_254_740_991
            || !preference.active.valid(preference.revision)
            || preference
                .previous
                .iter()
                .chain(&preference.staged)
                .any(|selection| {
                    !selection.valid(preference.revision) || selection == &preference.active
                })
        {
            return Err(Unavailable);
        }
        Ok(preference)
    }

    fn encoded(&self) -> Result<String> {
        serde_json::to_string(self).map_err(|_| Unavailable)
    }

    fn digest(&self, client: &Client, model: &Semantic) -> Result<String> {
        let mut bytes = client.metadata().database_identity.to_vec();
        bytes.extend_from_slice(model.space_id().as_bytes());
        bytes.extend_from_slice(self.encoded()?.as_bytes());
        Ok(sha256(bytes))
    }

    fn changed(&self) -> Result<Self> {
        let revision = self
            .revision
            .checked_add(1)
            .filter(|v| *v <= 9_007_199_254_740_991)
            .ok_or(Unavailable)?;
        Ok(Self {
            revision,
            ..self.clone()
        })
    }

    fn output(&self, client: &Client, model: &Semantic, health: &mut Value) -> Result<()> {
        health["profileDigest"] = json!(self.digest(client, model)?);
        health["restartRequired"] = json!(self.staged.is_some());
        if let Some(staged) = &self.staged {
            health["stagedProfile"] = json!(staged.model.id());
        }
        if let Some(previous) = self
            .staged
            .as_ref()
            .map(|_| &self.active)
            .or(self.previous.as_ref())
        {
            health["rollbackProfile"] = json!(previous.model.id());
        }
        if self.activation_failed {
            health["profileFallback"] = json!("activation_failed");
        }
        Ok(())
    }
}

fn approved_file(path: &Path) -> Result<Vec<u8>> {
    let directory = path.parent().ok_or(NotReady)?;
    let recall = directory.parent().ok_or(NotReady)?;
    for root in [recall, directory] {
        let metadata = fs::symlink_metadata(root).map_err(|_| NotReady)?;
        if !metadata.is_dir() || !owner(&metadata) {
            return Err(NotReady);
        }
    }
    let original = fs::symlink_metadata(path).map_err(|_| NotReady)?;
    if !original.is_file() || !owner(&original) || !(1..=MAX_PROOF).contains(&original.len()) {
        return Err(NotReady);
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path).map_err(|_| NotReady)?;
    let metadata = file.metadata().map_err(|_| NotReady)?;
    if !metadata.is_file() || !owner(&metadata) || original.len() != metadata.len() {
        return Err(NotReady);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1
            || (metadata.dev(), metadata.ino()) != (original.dev(), original.ino())
        {
            return Err(NotReady);
        }
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_PROOF + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| NotReady)?;
    if bytes.len() as u64 != metadata.len() {
        return Err(NotReady);
    }
    Ok(bytes)
}

#[cfg(unix)]
fn owner(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    metadata.uid() == unsafe { libc::geteuid() } && metadata.mode() & 0o022 == 0
}

#[cfg(not(unix))]
fn owner(_: &fs::Metadata) -> bool {
    false
}

fn count(data: &Value, field: &str) -> Result<u64> {
    data[field].as_u64().ok_or(NotReady)
}

fn verify_measurement(report: &Value, model: &Semantic) -> Result<i64> {
    let recorded = model.validate_readiness(report).ok_or(NotReady)?;
    let observations = count(report, "observations")?;
    let eligible = count(report, "eligible_documents")?;
    let chunks = count(report, "unique_chunks")?;
    let inference = &report["inference"];
    let queries = &report["queries"];
    let used = count(queries, "used")?;
    let calls = count(queries, "calls")?;
    let profile = model.profile();
    let pin = model.config().pin;
    let artifacts = pin
        .artifacts
        .iter()
        .map(|a| json!({"file":a.name,"sha256":a.sha256,"bytes":a.size}))
        .collect::<Vec<_>>();
    if report["variant"] != "real"
        || report["evidence"] != "local_okf_snapshot"
        || report["algorithm"] != "hybrid"
        || report["level"] != "ranking"
        || report["cutoff"] != 5
        || report["analyzer"] != analysis::REVISION
        || report["chunk_revision"] != markdown::CHUNK_REVISION
        || !(10..=4096).contains(&observations)
        || eligible == 0
        || count(report, "documents")? < eligible
        || count(report, "indexed_documents")? != eligible
        || !(1..=50_000).contains(&chunks)
        || count(&report["quality"]["all"], "queries")? != observations
        || report["pairs"].as_array().is_none_or(|pairs| {
            pairs.len() as u64 != observations
                || pairs
                    .iter()
                    .any(|row| !row["correct"].is_boolean() || !row["elapsed_us"].is_u64())
        })
        || !report["eligible_sha256"].as_str().is_some_and(valid_digest)
        || !report["passage_membership_sha256"]
            .as_str()
            .is_some_and(valid_digest)
        || inference["model"] != profile.model_id
        || inference["revision"] != pin.revision
        || inference["repository"] != pin.repository
        || inference["profile"] != profile.revision
        || inference["space"] != model.space_id()
        || inference["dimensions"] != profile.dimensions
        || inference["max_length"] != profile.max_length
        || inference["query_prefix"] != profile.query_prefix
        || inference["document_prefix"] != profile.document_prefix
        || inference["normalization"] != "l2-f64-v1"
        || inference["pooling"] != format!("{:?}", profile.pooling)
        || inference["artifacts"] != Value::Array(artifacts)
        || count(inference, "completed")? != chunks
        || count(inference, "batch_calls")? == 0
        || count(inference, "written_bytes")? == 0
        || count(inference, "reopened_chunks")? != chunks
        || count(inference, "reopened_documents")? != eligible
        || [
            "failed",
            "dropped",
            "pending",
            "evictions",
            "reopened_batch_calls",
        ]
        .iter()
        .any(|key| inference[*key] != 0)
        || !(1..=observations).contains(&used)
        || !(1..=used).contains(&calls)
        || count(queries, "skipped")? != observations - used
        || count(queries, "cache_probes")? != used
        || count(queries, "hits")? != (2 * used) - calls
        || queries["fallbacks"] != 0
        || queries["failures"] != 0
    {
        return Err(NotReady);
    }
    Ok(recorded)
}

fn fraction(row: &Value, name: &str) -> Result<f64> {
    row[name]
        .as_f64()
        .filter(|v| (0.0..=1.0).contains(v))
        .ok_or(NotReady)
}

fn quality(before: &Value, after: &Value) -> Result<()> {
    let mut improved = false;
    let mut total = 0;
    for group in ["th-th", "th-en", "en-th", "en-en", "mixed"] {
        let selector = format!("split/holdout/concept/{group}");
        let baseline = &before["quality"][&selector];
        let candidate = &after["quality"][&selector];
        let positives = count(baseline, "positives")?;
        let negatives = count(baseline, "negatives")?;
        if !(1..=4096).contains(&positives) || !(1..=4096).contains(&negatives) {
            return Err(NotReady);
        }
        total += positives + negatives;
        for row in [baseline, candidate] {
            if count(row, "queries")? != positives + negatives
                || count(row, "positives")? != positives
                || count(row, "negatives")? != negatives
            {
                return Err(NotReady);
            }
            for (counter, metric, n) in [
                ("top_match_correct", "precision_at_1", positives),
                (
                    "positive_abstentions",
                    "positive_abstention_rate",
                    positives,
                ),
                ("negative_false_positives", "false_positive_rate", negatives),
            ] {
                let k = count(row, counter)?;
                let expected = (k as f64 / n as f64 * 10_000.0).round() / 10_000.0;
                if k > n || (fraction(row, metric)? - expected).abs() > f64::EPSILON {
                    return Err(NotReady);
                }
            }
        }
        for metric in [
            "recall_at_5",
            "precision_at_1",
            "precision_at_3",
            "precision_at_5",
            "mrr",
            "ndcg_at_5",
            "false_positive_rate",
            "positive_abstention_rate",
        ] {
            let delta = fraction(candidate, metric)? - fraction(baseline, metric)?;
            let gain = if matches!(metric, "false_positive_rate" | "positive_abstention_rate") {
                -delta
            } else {
                delta
            };
            if gain < 0.0 {
                return Err(NotReady);
            }
            improved |= gain > 0.0;
        }
    }
    if !improved
        || total > count(before, "observations")?
        || [before, after]
            .iter()
            .any(|r| r["quality"]["split/holdout"]["queries"] != total)
    {
        return Err(NotReady);
    }
    Ok(())
}

impl Pair {
    fn verify(
        &self,
        data: &Path,
        active: &Semantic,
        target: &Semantic,
        fresh: bool,
    ) -> Result<Value> {
        if !self.valid() || active.model() == target.model() {
            return Err(NotReady);
        }
        let [baseline, candidate] = self.paths(data);
        let report = |path: &Path, digest: &str| -> Result<Value> {
            let bytes = approved_file(path)?;
            if sha256(&bytes) != digest {
                return Err(NotReady);
            }
            serde_json::from_slice(&bytes).map_err(|_| NotReady)
        };
        let before = report(&baseline, &self.baseline)?;
        let after = report(&candidate, &self.candidate)?;
        let old = verify_measurement(&before, active)?;
        let new = verify_measurement(&after, target)?;
        let now = chrono::Utc::now().timestamp_millis();
        if old.max(new) > now
            || old.abs_diff(new) > DAY_MS as u64
            || fresh && now - old.min(new) > DAY_MS * 7
            || !same_cohort(&before, &after)
        {
            return Err(NotReady);
        }
        quality(&before, &after)?;
        Ok(after)
    }
}

fn same_cohort(before: &Value, after: &Value) -> bool {
    let build = &before["build"];
    let positive = |value: &Value| value.as_u64().is_some_and(|n| n > 0);
    let target = before.get("target_executable_bytes");
    ["version", "os", "arch"].iter().all(|key| {
        build[*key]
            .as_str()
            .is_some_and(|text| !text.trim().is_empty())
    }) && build["debug_assertions"].is_boolean()
        && positive(&build["parallelism"])
        && positive(&before["benchmark_executable_bytes"])
        && target.is_some_and(|value| value.is_null() || positive(value))
        && target == after.get("target_executable_bytes")
        && before["readiness"]["membership"] == after["readiness"]["membership"]
        && [
            "build",
            "benchmark_executable_bytes",
            "documents",
            "eligible_documents",
            "indexed_documents",
            "unique_chunks",
            "observations",
            "corpus_sha256",
            "eligible_sha256",
            "observations_sha256",
            "passage_membership_sha256",
        ]
        .iter()
        .all(|k| before[*k] == after[*k])
}

fn matches_collection(
    report: &Value,
    all: &[crate::resources::recall::document::Document],
    eligible: &[crate::resources::recall::document::Document],
) -> bool {
    use crate::resources::recall::semantic::embedding_chunks;
    use std::collections::BTreeSet;

    let Ok(expected) = count(report, "unique_chunks") else {
        return false;
    };
    if expected == 0
        || report["documents"] != all.len()
        || report["eligible_documents"] != eligible.len()
        || report["corpus_sha256"] != fingerprint(all)
        || report["eligible_sha256"] != fingerprint(eligible)
    {
        return false;
    }
    let mut chunks = BTreeSet::new();
    for doc in eligible {
        let passages = embedding_chunks(doc);
        if passages.is_empty() {
            return false;
        }
        chunks.extend(passages.into_iter().map(|(hash, _)| hash));
        if chunks.len() as u64 > expected {
            return false;
        }
    }
    chunks.len() as u64 == expected
        && report["passage_membership_sha256"] == sha256(chunks.into_iter().collect::<String>())
}

fn collection(
    state: &memory::State,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<Vec<crate::resources::recall::document::Document>> {
    let documents =
        memory::document_snapshot(&state.root, state.limits.clone(), now).map_err(|_| NotReady)?;
    if documents.is_empty() {
        return Err(NotReady);
    }
    Ok(documents)
}

fn fingerprint(documents: &[crate::resources::recall::document::Document]) -> String {
    let mut seal = String::new();
    for doc in documents {
        seal.push_str(&sha256(crate::resources::recall::index::key(
            doc.scope, doc.kind, &doc.id,
        )));
        seal.push_str(&doc.source.content_hash);
    }
    sha256(seal)
}

fn scope_key(model: &Semantic, state: &memory::State) -> String {
    model.scope_revision(
        &[
            b"okf\0".as_slice(),
            state.root.as_os_str().as_encoded_bytes(),
        ]
        .concat(),
    )
}

fn installed(model: &Semantic) -> bool {
    let dir = model.directory();
    dir.canonicalize().is_ok_and(|canonical| canonical == dir)
        && provision::is_provisioned(&dir, &model.config().pin)
}

impl Generation {
    fn matches(&self, model: &Semantic) -> bool {
        if self.space != model.space_id() || !valid_digest(&self.scope) {
            return false;
        }
        self.matches_file(model, model.checkpoint_path(&self.scope))
    }

    fn matches_staged(&self, model: &Semantic) -> bool {
        self.matches(model) && self.matches_file(model, model.vector_path(&self.scope))
    }

    fn matches_file(&self, model: &Semantic, path: Option<PathBuf>) -> bool {
        let Some(path) = path else {
            return false;
        };
        crate::resources::recall::vectors::VectorCache::persisted_seal(
            path,
            &self.scope,
            model.profile().dimensions,
        )
        .is_some_and(|(projection, chunks)| projection == self.projection && chunks == self.chunks)
    }
}

fn commit(
    client: &Client,
    original: &Preference,
    next: &Preference,
    caller: Option<&Context>,
) -> Result<()> {
    let expected = if original.revision == 0 {
        None
    } else {
        Some(parse_json(&original.encoded()?).map_err(|_| Unavailable)?)
    };
    let document = Document::new(parse_json(&next.encoded()?).map_err(|_| Unavailable)?)
        .map_err(|_| Unavailable)?;
    let owner = caller.cloned();
    client
        .submit(move |tx| {
            if let Some(context) = owner {
                if context.cancellation.is_cancelled() {
                    return Ok(Err(Cancelled));
                }
                let Some(row) = tx.get::<SessionTable>(&key(context.session_id.as_lossless()))?
                else {
                    return Ok(Err(Denied));
                };
                if row.time_removed.is_some()
                    || row.time_archived.is_some()
                    || row.revert.is_some()
                    || row.origin.is_some()
                    || row.parent_id.is_some()
                    || row.scope.as_str() != Some("bound")
                    || row
                        .agent
                        .as_ref()
                        .is_some_and(|agent| agent != &context.agent)
                {
                    return Ok(Err(Denied));
                }
            }
            let current = tx.get::<KvTable>(&key(&KEY.into()))?;
            if current.as_ref().map(|record| record.value.value()) != expected.as_ref() {
                return Ok(Err(Stale));
            }
            resources::set_kv(
                tx,
                &KEY.into(),
                &document,
                chrono::Utc::now().timestamp_millis(),
            )?;
            Ok(Ok(()))
        })
        .and_then(|receipt| receipt.wait())
        .map_err(|_| Unavailable)?
}

impl Preference {
    fn activate(&self, data: &Path, client: &Client) -> Result<Arc<Semantic>> {
        let active = self.active.open(data);
        let Some(staged) = &self.staged else {
            return Ok(active);
        };
        let target = staged.open(data);
        let rollback = self.previous.as_ref() == Some(staged);
        let can_activate = (rollback
            || staged.model == self.active.model
            || staged
                .evidence
                .as_ref()
                .is_some_and(|pair| pair.verify(data, &active, &target, false).is_ok()))
            && staged
                .generation
                .as_ref()
                .map_or(rollback && staged.model == Model::Bge, |g| {
                    if rollback {
                        g.matches(&target)
                    } else {
                        g.matches_staged(&target)
                    }
                })
            && target
                .directory()
                .canonicalize()
                .is_ok_and(|actual| actual == target.directory())
            && target.load_for_activation();
        let mut published = self.changed()?;
        published.staged = None;
        published.activation_failed = !can_activate;
        if can_activate {
            published.active = staged.clone();
            published.previous = Some(self.active.clone());
        }
        commit(client, self, &published, None)?;
        Ok(if can_activate { target } else { active })
    }
}

impl Memory {
    pub fn start_semantic(client: &Client, data: &Path) -> Arc<Semantic> {
        let prepared = Preference::read(client).and_then(|preference| {
            preference
                .activate(data, client)
                .map(|model| (model, preference.paused))
        });
        let Ok((model, paused)) = prepared else {
            let fallback = Model::Bge.open(data);
            fallback.disable();
            return fallback;
        };
        model.set_paused(paused);
        model.warm_if_provisioned();
        model
    }

    pub fn settle_local(&self, input: JsonValue, context: Context) -> ToolFuture<'_> {
        Box::pin(async move {
            self.control(input, context)
                .await
                .map_err(ProfileRefusal::failure)
        })
    }
}

async fn current(context: &Context) -> Result<()> {
    if !matches!(&context.source, tool_invocation::Source::External(source) if !source.invocation_id.is_empty() && source.invocation_id==context.invocation_id)
        || context.current.is_none()
    {
        return Err(Denied);
    }
    if !super::active(context).await {
        return Err(Cancelled);
    }
    Ok(())
}

async fn blocking<T: Send + 'static>(
    operation: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    exec::spawn_blocking(operation)
        .await
        .map_err(|_| Unavailable)?
}

fn view(
    service: &memory::Service,
    status: &memory::State,
    preference: Option<&Preference>,
    client: &Client,
) -> Result<JsonValue> {
    let mut value = status_output(status.clone());
    if let Some(mut health) = service.retrieval_status(status).map_err(|_| Unavailable)?
        && let JsonValue::Object(fields) = &mut value
    {
        let model = service.semantic().ok_or(Unavailable)?;
        if let Some(preference) = preference {
            preference.output(client, model, &mut health)?;
        } else {
            health["profileFallback"] = json!("selection_unavailable");
            health["restartRequired"] = json!(false);
        }
        fields.insert(
            "embedding".into(),
            json_string(health["state"].as_str().unwrap_or("unknown").to_owned()),
        );
        fields.insert(
            "retrieval".into(),
            parse_json(&health.to_string()).map_err(|_| Unavailable)?,
        );
    }
    Ok(value)
}

fn ready_for(
    request: &Request,
    preference: &Preference,
    active: &Semantic,
    client: &Client,
    data: &Path,
) -> Result<()> {
    let expected = preference.active.open(data);
    if request.expected.as_deref() != Some(preference.digest(client, active)?.as_str())
        || active.space_id() != expected.space_id()
        || active.cache().revision() != expected.cache().revision()
        || active.health().paused != preference.paused
    {
        return Err(Stale);
    }
    match request.action {
        Action::Switch if request.profile == preference.active.model => Err(InvalidInput),
        Action::Switch | Action::Reindex if preference.staged.is_some() => Err(Stale),
        Action::Switch | Action::Reindex if preference.paused => Err(NotReady),
        Action::Rollback if preference.staged.is_none() && preference.previous.is_none() => {
            Err(NotReady)
        }
        Action::Rollback if preference.staged.is_none() => {
            if preference
                .previous
                .as_ref()
                .is_some_and(|selection| selection.model == request.profile)
            {
                Ok(())
            } else {
                Err(Stale)
            }
        }
        Action::Switch => Ok(()),
        _ if request.profile != preference.active.model => Err(Stale),
        _ => Ok(()),
    }
}

struct Stage<'a> {
    state: &'a memory::State,
    data: &'a Path,
    active: &'a Semantic,
    target: &'a Semantic,
    pair: Option<&'a Pair>,
    revision: u64,
}

impl Stage<'_> {
    fn prepare(
        &self,
        service: &memory::Service,
        still_allowed: impl Fn() -> bool,
    ) -> Result<Generation> {
        let changing = self.active.model() != self.target.model();
        let report = self
            .pair
            .map(|pair| pair.verify(self.data, self.active, self.target, true))
            .transpose()?;
        if changing != report.is_some() {
            return Err(NotReady);
        }
        if !still_allowed() {
            return Err(Cancelled);
        }
        let now = service.now();
        let all = collection(self.state, now)?;
        let mut eligible = all
            .iter()
            .filter(|d| d.lifecycle.eligible(now.timestamp()))
            .cloned()
            .collect::<Vec<_>>();
        if eligible.is_empty()
            || report
                .as_ref()
                .is_some_and(|report| !matches_collection(report, &all, &eligible))
        {
            return Err(NotReady);
        }
        if !installed(self.active)
            || changing
                && (self.target.directory().canonicalize().ok().as_ref()
                    != Some(&self.target.directory())
                    || !self.target.load_for_activation())
        {
            return Err(NotReady);
        }
        if !still_allowed() {
            return Err(Cancelled);
        }
        if self.state.scope == Scope::Knowledge {
            for doc in &mut eligible {
                doc.scope = crate::resources::recall::document::Scope::Knowledge;
            }
        }
        let scope = scope_key(self.target, self.state);
        let (projection, chunks) = self
            .target
            .prepare_generation(&scope, &eligible, &still_allowed)
            .map_err(|_| if still_allowed() { NotReady } else { Cancelled })?;
        if report
            .as_ref()
            .is_some_and(|report| report["unique_chunks"] != chunks)
        {
            return Err(NotReady);
        }
        let generation = Generation {
            number: self.revision,
            scope,
            projection,
            space: self.target.space_id().to_owned(),
            chunks,
        };
        if !still_allowed() {
            return Err(Cancelled);
        }
        let now = service.now();
        if service.layout(self.state.scope).as_ref() != Ok(self.state)
            || all
                .iter()
                .filter(|d| d.lifecycle.eligible(now.timestamp()))
                .count()
                != eligible.len()
            || collection(self.state, now)? != all
            || !generation.matches_staged(self.target)
        {
            return Err(Stale);
        }
        if let Some(pair) = self.pair {
            pair.verify(self.data, self.active, self.target, true)?;
        }
        Ok(generation)
    }
}

struct Access {
    context: Context,
    policy: Arc<crate::tools::context::policy::LeafPolicy>,
    read: Vec<LosslessString>,
    write: Vec<LosslessString>,
    external: Vec<LosslessString>,
    metadata: JsonObject,
}

impl Access {
    async fn authorize(&self, action: &str, targets: &[LosslessString]) -> Result<()> {
        if targets.is_empty() {
            return Ok(());
        }
        self.policy
            .assert(
                &self.context,
                action,
                targets.to_vec(),
                targets.to_vec(),
                Some(self.metadata.clone()),
            )
            .await
            .map_err(ProfileRefusal::policy)
    }

    async fn read(&self, start: usize) -> Result<()> {
        self.authorize("external_directory", &self.external).await?;
        self.authorize("memory", &self.read[start..]).await?;
        self.authorize("memory_read", &self.read[start..]).await
    }

    async fn reserve(&self) -> Result<crate::process::guardrails::Reservation> {
        self.authorize("memory_write", &self.write).await?;
        self.policy
            .reserve(
                &self.context,
                "file_mutation",
                self.write.clone(),
                Some(self.metadata.clone()),
            )
            .await
            .map_err(ProfileRefusal::policy)
    }

    fn valid(&self) -> bool {
        use crate::tools::policy::Effect;
        let context = &self.context;
        if context.cancellation.is_cancelled() {
            return false;
        }
        for (action, targets) in [
            ("external_directory", &self.external),
            ("memory", &self.read),
            ("memory_read", &self.read),
            ("memory_write", &self.write),
        ] {
            if targets.iter().any(|target| {
                !matches!(
                    self.policy.permissions.evaluate_effective(
                        &context.session_id,
                        Some(&context.agent),
                        &action.into(),
                        target
                    ),
                    Ok(Effect::Allow | Effect::Ask)
                )
            }) {
                return false;
            }
        }
        self.policy
            .guardrails
            .evaluate(&crate::process::guardrails::Input {
                session_id: context.session_id.clone(),
                action: "file_mutation".into(),
                resources: self.write.clone(),
                metadata: Some(self.metadata.clone()),
                skip_review: false,
                holder: Some(context.invocation_id.clone()),
                source: Some(context.source.clone()),
            })
            .is_ok_and(|rule| rule.effect != Effect::Deny)
    }

    fn model(&mut self, directory: &Path, model: &Semantic, write: bool) -> Result<()> {
        let dir = model.directory();
        self.target(directory, &dir, &dir, write)?;
        for file in model.model_files() {
            self.target(directory, &dir, &file, write)?;
        }
        Ok(())
    }

    fn file(&mut self, directory: &Path, target: &Path, write: bool) -> Result<()> {
        self.target(directory, target.parent().ok_or(Denied)?, target, write)
    }

    fn target(
        &mut self,
        directory: &Path,
        boundary: &Path,
        target: &Path,
        write: bool,
    ) -> Result<()> {
        if !target.is_absolute() || target.to_str().is_none() {
            return Err(Denied);
        }
        if !target.starts_with(directory) {
            let pattern = path(&boundary.join("*"));
            if !self.external.contains(&pattern) {
                self.external.push(pattern);
            }
        }
        self.read.push(path(target));
        if write {
            self.write.push(path(target));
        }
        Ok(())
    }
}

impl Memory {
    async fn control(&self, input: JsonValue, context: Context) -> Result<ToolOutput> {
        let request = Request::decode(&input)?;
        current(&context).await?;
        let sessions = self.sessions.as_ref().ok_or(Denied)?;
        let client = sessions.client.clone();
        let active = self.service.semantic().cloned().ok_or(Unavailable)?;
        let data = active
            .config()
            .models
            .parent()
            .ok_or(Unavailable)?
            .to_owned();
        let service = self.service.clone();
        let scope = request.scope;
        let status = blocking(move || service.layout(scope).map_err(|_| Denied)).await?;
        if !status.enabled && request.action != Action::Status {
            return Err(Denied);
        }
        let mut metadata = object(&input).map_err(|_| InvalidInput)?.clone();
        let operation = text(&metadata, "action").map_err(|_| InvalidInput)?;
        metadata.insert(
            "operation".into(),
            json_string(if request.action == Action::Status {
                "read"
            } else {
                "write"
            }),
        );
        metadata.insert("memoryAction".into(), json_string(operation));
        let mut access = Access {
            context: context.clone(),
            policy: self.policy.clone(),
            metadata,
            read: vec![path(&status.root), RESOURCE.into()],
            write: Vec::new(),
            external: Vec::new(),
        };
        access.read(0).await?;
        current(&context).await?;
        let source = client.clone();
        let preference = blocking(move || Preference::read(&source)).await;
        if request.action == Action::Status {
            let service = self.service.clone();
            let value =
                blocking(move || view(&service, &status, preference.as_ref().ok(), &client))
                    .await?;
            current(&context).await?;
            return output(value).map_err(|_| Unavailable);
        }
        let preference = preference?;
        let mut next = preference.changed()?;
        let target = if request.profile == preference.active.model {
            active.clone()
        } else {
            request.profile.open(&data)
        };
        let mut stage = None;
        if request.action != Action::Install {
            ready_for(&request, &preference, &active, &client, &data)?;
            access.write.extend([path(&status.root), RESOURCE.into()]);
        }
        match request.action {
            Action::Status => return Err(InvalidInput),
            Action::Install => {
                access.write.push(path(&status.root));
                access.model(&status.directory, &target, true)?;
            }
            Action::Pause | Action::Resume => {
                next.paused = request.action == Action::Pause;
                if preference.paused == next.paused {
                    next = preference.clone();
                }
            }
            Action::Retry => {
                access.model(&status.directory, &active, false)?;
            }
            Action::Switch | Action::Reindex => {
                let candidate = target.generation(next.revision);
                let revision = scope_key(&candidate, &status);
                let vector_path = candidate.vector_path(&revision).ok_or(Unavailable)?;
                if vector_path.starts_with(&status.root)
                    || vector_path.starts_with(&status.knowledge_root)
                {
                    return Err(Denied);
                }
                let checkpoint = candidate.checkpoint_path(&revision).ok_or(Unavailable)?;
                for file in [vector_path, checkpoint] {
                    access.file(&status.directory, &file, true)?;
                    access.file(&status.directory, &file.with_added_extension("lock"), true)?;
                }
                access.model(&status.directory, &candidate, false)?;
                if let Some(pair) = &request.pair {
                    access.model(&status.directory, &active, false)?;
                    for proof in pair.paths(&data) {
                        access.file(&status.directory, &proof, false)?;
                    }
                }
                stage = Some(candidate);
            }
            Action::Rollback => {
                if next.staged.is_some() {
                    next.staged = None;
                } else {
                    let previous = next.previous.as_ref().ok_or(NotReady)?;
                    let model = previous.open(&data);
                    access.model(&status.directory, &model, false)?;
                    if let Some(g) = &previous.generation {
                        access.file(
                            &status.directory,
                            &model.vector_path(&g.scope).ok_or(Unavailable)?,
                            false,
                        )?;
                        access.file(
                            &status.directory,
                            &model.checkpoint_path(&g.scope).ok_or(Unavailable)?,
                            false,
                        )?;
                    }
                    next.staged = Some(previous.clone());
                }
                next.activation_failed = false;
            }
        }
        if access.read.len() > 2 {
            access.read(2).await?;
        }
        let reservation = access.reserve().await?;
        current(&context).await?;
        let lock = Arc::new(active.try_control().ok_or(Stale)?);
        let checked = client.clone();
        let observed = preference.clone();
        let service = self.service.clone();
        let state = status.clone();
        let access = Arc::new(access);
        let verify = access.clone();
        blocking(move || {
            if !verify.valid() {
                return Err(Denied);
            }
            if service.layout(scope).as_ref() != Ok(&state)
                || Preference::read(&checked)? != observed
            {
                return Err(Stale);
            }
            Ok(())
        })
        .await?;
        current(&context).await?;
        if request.action == Action::Install {
            let result = Self::install_model(&target)
                .await
                .map_err(|_| Unavailable)?;
            if Arc::ptr_eq(&active, &target) {
                target.warm_if_provisioned();
            }
            return Ok(result);
        }
        if let Some(candidate) = stage {
            let service = self.service.clone();
            let state = status.clone();
            let running = active.clone();
            let pair = request.pair.clone();
            let revision = next.revision;
            let root = data.clone();
            let validate = access.clone();
            let held = (reservation.clone(), lock.clone());
            let prepared = blocking(move || {
                let _held = held;
                let stage = Stage {
                    state: &state,
                    data: &root,
                    active: &running,
                    target: &candidate,
                    pair: pair.as_ref(),
                    revision,
                };
                stage.prepare(&service, || !validate.context.cancellation.is_cancelled())
            })
            .await?;
            next.staged = Some(Selection {
                model: request.profile,
                generation: Some(prepared),
                evidence: request
                    .pair
                    .clone()
                    .or_else(|| preference.active.evidence.clone()),
            });
            next.activation_failed = false;
        } else if request.action == Action::Rollback
            && let Some(staged) = next.staged.clone()
        {
            let root = data.clone();
            blocking(move || {
                let target = staged.open(&root);
                if !installed(&target)
                    || staged
                        .generation
                        .as_ref()
                        .is_some_and(|g| !g.matches(&target))
                {
                    return Err(NotReady);
                }
                Ok(())
            })
            .await?;
        }
        current(&context).await?;
        let service = self.service.clone();
        let value = blocking(move || {
            let _lock = lock;
            let _reservation = reservation;
            if context.cancellation.is_cancelled() {
                return Err(Cancelled);
            }
            if !access.valid() {
                return Err(Denied);
            }
            if service.layout(scope).as_ref() != Ok(&status) {
                return Err(Stale);
            }
            let mut receipt = view(&service, &status, Some(&next), &client)?;
            if preference != next {
                commit(&client, &preference, &next, Some(&context))?;
                active.set_paused(next.paused);
                if request.action == Action::Retry {
                    active.retry_failed();
                }
            }
            if let JsonValue::Object(fields) = &mut receipt
                && let Some(JsonValue::Object(health)) = fields.get_mut(&"retrieval".into())
            {
                health.insert("paused".into(), JsonValue::Bool(next.paused));
            }
            Ok(receipt)
        })
        .await?;
        output(value).map_err(|_| Unavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rollback_checkpoint_survives_serving_deletion_but_rejects_tampering() {
        use crate::resources::recall::{
            error::Error,
            semantic::{Embedder, embedding_chunks},
            vectors::VectorCache,
        };

        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                fs::remove_dir_all(&self.0).unwrap();
            }
        }
        struct FixtureEmbedder;
        impl Embedder for FixtureEmbedder {
            fn embed(&mut self, texts: &[String]) -> std::result::Result<Vec<Vec<f32>>, Error> {
                Ok(vec![vec![1.0; provision::DIMENSIONS]; texts.len()])
            }
        }

        let dir = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(crate::platform::identifier("cue-rollback-").unwrap());
        fs::create_dir(&dir).unwrap();
        let scratch = Scratch(dir);
        let root = scratch.0.join("okf");
        fs::create_dir(&root).unwrap();
        fs::write(
            root.join("cue-recall.md"),
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../docs/okf/cue-recall.md"
            )),
        )
        .unwrap();
        let docs = memory::document_snapshot(&root, memory::Limits::default(), chrono::Utc::now())
            .unwrap();
        let keys: Vec<_> = docs
            .iter()
            .flat_map(embedding_chunks)
            .map(|v| v.0)
            .collect();
        assert!(keys.len() > 1);
        let config = Config::new(
            scratch.0.join("models"),
            Some(scratch.0.join("recall/vectors.bin")),
        );
        let open =
            || Semantic::with_embedder(config.clone(), Box::new(FixtureEmbedder)).generation(1);
        let identity = [b"okf\0".as_slice(), root.as_os_str().as_encoded_bytes()].concat();
        let model = open();
        let scope = model.scope_revision(&identity);
        let (projection, chunks) = model.prepare_generation(&scope, &docs, || true).unwrap();
        let generation = Generation {
            number: 1,
            space: model.space_id().to_owned(),
            scope,
            projection,
            chunks,
        };
        assert_eq!(chunks as usize, keys.len());
        assert!(generation.matches(&model));
        assert!(generation.matches_staged(&model));
        let live = model.scoped(&identity);
        assert!(keys.iter().all(|key| live.cache().contains(key)));
        assert!(live.cache().remove_many(&[keys[0].clone()].into()));
        live.cache().persist().unwrap();
        drop(live);
        drop(model);

        let reopened = open();
        let serving = reopened.scoped(&identity);
        assert!(!serving.cache().contains(&keys[0]));
        assert!(serving.cache().contains(&keys[1]));
        assert!(!generation.matches_staged(&reopened));
        assert!(
            generation.matches(&reopened),
            "serving deletion invalidated the sealed rollback generation"
        );
        let journal = reopened.vector_path(&generation.scope).unwrap();
        let seal = (generation.projection.clone(), chunks);
        let dimensions = reopened.profile().dimensions;
        let checkpoint = fs::read_dir(journal.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path != &journal
                    && VectorCache::persisted_seal(path.clone(), &generation.scope, dimensions)
                        .as_ref()
                        == Some(&seal)
            })
            .expect("distinct immutable checkpoint");
        let mut bytes = fs::read(&checkpoint).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(checkpoint, bytes).unwrap();
        assert!(!generation.matches(&open()));
        let serving = open().scoped(&identity);
        assert!(!serving.cache().contains(&keys[0]));
        assert!(serving.cache().contains(&keys[1]));
    }

    #[test]
    fn profile_report_cohort_requires_matching_build() {
        let executable = std::env::current_exe().unwrap();
        let bytes = fs::metadata(&executable).unwrap().len();
        let build = json!({
            "version": env!("CARGO_PKG_VERSION"),
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "debug_assertions": cfg!(debug_assertions),
            "parallelism": std::thread::available_parallelism().unwrap().get(),
        });
        let report = json!({
            "build": build,
            "benchmark_executable_bytes": bytes,
            "target_executable_bytes": null,
        });
        assert!(same_cohort(&report, &report));
        for field in ["build", "benchmark_executable_bytes"] {
            let mut missing = report.clone();
            missing.as_object_mut().unwrap().remove(field).unwrap();
            assert!(!same_cohort(&report, &missing), "ignored missing {field}");
            assert!(!same_cohort(&missing, &missing), "accepted absent {field}");
        }
        for field in ["version", "os", "arch", "debug_assertions", "parallelism"] {
            let mut missing = report.clone();
            missing["build"]
                .as_object_mut()
                .unwrap()
                .remove(field)
                .unwrap();
            assert!(!same_cohort(&report, &missing), "ignored build.{field}");
            assert!(
                !same_cohort(&missing, &missing),
                "accepted absent build.{field}"
            );
        }
        let mut measured = report.clone();
        measured["target_executable_bytes"] = json!(bytes);
        assert!(same_cohort(&measured, &measured));
        assert!(!same_cohort(&report, &measured));
    }

    #[test]
    fn profile_staging_matches_actual_passage_membership() {
        use crate::resources::recall::semantic::embedding_chunks;
        use std::collections::BTreeSet;
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/okf")
            .canonicalize()
            .unwrap();
        let now = chrono::Utc::now();
        let all = memory::document_snapshot(&root, memory::Limits::default(), now).unwrap();
        let eligible = all
            .iter()
            .filter(|doc| doc.lifecycle.eligible(now.timestamp()))
            .cloned()
            .collect::<Vec<_>>();
        let mut chunks = eligible
            .iter()
            .flat_map(embedding_chunks)
            .map(|(hash, _)| hash)
            .collect::<BTreeSet<_>>();
        assert!(chunks.len() > 1);
        let membership =
            |keys: &BTreeSet<String>| sha256(keys.iter().map(String::as_str).collect::<String>());
        let mut report = json!({
            "corpus_sha256": fingerprint(&all),
            "eligible_sha256": fingerprint(&eligible),
            "documents": all.len(),
            "eligible_documents": eligible.len(),
            "unique_chunks": chunks.len(),
            "passage_membership_sha256": membership(&chunks),
        });
        assert!(matches_collection(&report, &all, &eligible));
        let document = eligible
            .iter()
            .map(|doc| &doc.source.content_hash)
            .find(|key| !chunks.contains(*key))
            .unwrap();
        let first = chunks.pop_first().unwrap();
        assert!(chunks.insert(document.clone()));
        assert_eq!(report["unique_chunks"], chunks.len());
        report["passage_membership_sha256"] = json!(membership(&chunks));
        assert!(
            !matches_collection(&report, &all, &eligible),
            "a document key replaced a real passage without changing the count"
        );
        assert!(chunks.remove(document));
        assert!(chunks.insert(first));
        report["passage_membership_sha256"] = json!(membership(&chunks));
        report
            .as_object_mut()
            .unwrap()
            .remove("unique_chunks")
            .unwrap();
        assert!(!matches_collection(&report, &all, &eligible));
    }
}
