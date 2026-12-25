use super::{
    compaction_job::Fence,
    compaction_policy::Resolved,
    compaction_summary::{self, Accepts, Generate, Plan, Rank, Run, Source, SourceSet},
    context_manifest::{
        self, Candidate, ContextItem, ContextItemKind, CoveredThrough, Manifest, ModelTokens,
        ProtectedStateEntry, ProtectedStateSource, RollingSummary, RuntimeEvidence,
        ValidationInput,
    },
    context_pressure::{scale_tokens, stored},
    history,
    model_history::{self, checkpoint_entry},
    projector, skill_status,
    store::Service,
    summary_toon::Memory,
};
use std::{
    collections::VecDeque,
    ops::{Bound, ControlFlow},
    sync::{Arc, Mutex},
};
use ycoding_schema::{
    DomainEncode, JsonValue, LosslessString, schema::NonNegativeInt, session, session_compaction,
    session_message, stringify_json,
};
use ycoding_store::{
    IndexOrder,
    resources::KvTable,
    session::{Job, SessionTable, source_holds, source_key, watch_source},
};

type Failure = session_compaction::FailureCode;

const MAX_RECENT_MESSAGES: i64 = 1_000;
const SOURCE_BYTES: usize = 16 * 1024 * 1024;
const FOLDED_BYTES: usize = 4 * 1024 * 1024;
const UNLIMITED_FOLD_BYTES: usize = 64 * 1024;

#[derive(Default)]
pub struct LiveState {
    pub required_texts: Vec<String>,
    pub protected_state: Vec<ProtectedStateEntry>,
}

pub type LoadLiveState = Arc<dyn Fn(&session::Id) -> Result<LiveState, Failure> + Send + Sync>;

pub struct Input<'a, 'g> {
    pub store: &'a Service,
    pub job: &'a Job,
    pub policy: &'a Resolved,
    /// What one helper request may hold, when its model says so. The target bounds it otherwise.
    pub helper_input_tokens: Option<i64>,
    pub token_ratio: f64,
    pub overhead_tokens: i64,
    pub generate: Option<Generate<'g>>,
    pub rank: Option<Rank<'g>>,
    pub live_state: LoadLiveState,
}

/// The size of the visible history. Only its newest rows can stay, so only they are kept apart.
struct History {
    keep: usize,
    rows: usize,
    units: usize,
    recent: VecDeque<(i64, usize, bool)>,
}

fn tokens(units: usize) -> i64 {
    ((units as f64 / 4.0) + 0.5).floor() as i64
}

fn json_units(value: &JsonValue) -> usize {
    stringify_json(value).encode_utf16().count()
}

fn message_units(message: &session_message::Info) -> usize {
    let (value, media) = stored(message);
    json_units(&value) + media.max(0) as usize * 4
}

impl History {
    fn new(keep: usize) -> Self {
        Self {
            keep,
            rows: 0,
            units: 0,
            recent: VecDeque::new(),
        }
    }

    fn push(&mut self, seq: i64, units: usize, team_view: bool) {
        self.rows += 1;
        self.units += units;
        self.recent.push_back((seq, units, team_view));
        if self.recent.len() > self.keep {
            self.recent.pop_front();
        }
    }

    fn input_tokens(&self) -> i64 {
        tokens(2 + self.units + self.rows.saturating_sub(1))
    }

    fn retained_with(&self, checkpoint: &JsonValue, through: i64) -> i64 {
        let mut seen_team_view = false;
        let mut retained = 2 + json_units(checkpoint);
        for (_, units, team_view) in self
            .recent
            .iter()
            .rev()
            .take_while(|(seq, _, _)| *seq > through)
        {
            if *team_view && std::mem::replace(&mut seen_team_view, true) {
                continue;
            }
            retained += units + 1;
        }
        tokens(retained)
    }

    fn retained_tokens(&self, summary: &str, through: i64) -> i64 {
        let checkpoint =
            checkpoint_entry(through, summary.into(), &"0".repeat(64), 1_000_000_000_000)
                .expect("checkpoint entry has a valid synthetic identity");
        self.retained_with(&checkpoint.message.encode(), through)
    }
}

/// The messages to summarise. They are dropped while a finished summary waits and read again when a
/// later check needs them.
struct Prepared {
    facts: Arc<Facts>,
    checkpoint: Option<Source>,
    sources: Vec<Source>,
}

/// What stays in memory with a finished summary.
struct Facts {
    recent: Vec<ContextItem>,
    covered: Option<ContextItem>,
    guidance: skill_status::Guidance,
    carried_bytes: usize,
    history: History,
    previous: Option<Memory>,
    checkpoint_anchor: Option<RollingSummary>,
    initial_tail: usize,
    source: LosslessString,
}

struct Tail {
    prepared: Arc<Prepared>,
    count: usize,
    checkpoint: Option<Source>,
    last: Source,
    required_skills: Vec<String>,
}

impl SourceSet for Tail {
    fn sources(&self) -> &[Source] {
        match &self.checkpoint {
            Some(checkpoint) => std::slice::from_ref(checkpoint),
            None => &self.prepared.sources[..self.count],
        }
    }
}

/// The material after the last summary: recent rows as evidence, older text folded when it grows.
struct Material {
    keep: usize,
    fold_bytes: usize,
    rows: usize,
    recent: VecDeque<(ContextItem, bool)>,
    sources: VecDeque<Source>,
    bytes: usize,
    peak: usize,
    memory: Option<Memory>,
}

impl Material {
    fn push(&mut self, item: ContextItem, team_view: bool, source: Source) -> Result<(), Failure> {
        self.rows += 1;
        self.recent.push_back((item, team_view));
        if self.recent.len() > self.keep {
            self.recent.pop_front();
        }
        self.bytes += source.bytes();
        self.peak = self.peak.max(self.bytes);
        self.sources.push_back(source);
        while self.bytes > SOURCE_BYTES && self.sources.len() > 1 {
            self.fold()?;
        }
        Ok(())
    }

    fn fold(&mut self) -> Result<(), Failure> {
        let mut folded = 0;
        let oldest = self.sources.len() - 1;
        let count = self
            .sources
            .iter()
            .take(oldest)
            .take_while(|source| {
                let more = folded < FOLDED_BYTES;
                folded += if more { source.bytes() } else { 0 };
                more
            })
            .count();
        let batch = self.sources.drain(..count).collect::<Vec<_>>();
        self.bytes -= folded;
        self.memory = Some(
            compaction_summary::fold(&batch, self.fold_bytes, self.memory.as_ref())
                .ok_or(Failure::ContextLimitUnresolved)?,
        );
        Ok(())
    }
}

#[derive(Clone)]
struct Preparation {
    source: LosslessString,
    keep_recent_messages: i64,
    max_manifest_bytes: usize,
    overhead: i64,
    token_ratio: f64,
}

fn prepare(
    store: &Service,
    job: &Job,
    session: &session::Id,
    input: Preparation,
) -> Result<Prepared, Failure> {
    let snapshot = store
        .client
        .snapshot()
        .map_err(|_| Failure::MigrationFailed)?;
    let checkpoint_anchor = if automatic(job) {
        model_history::checkpoint_source(&snapshot, session)
            .map_err(|_| Failure::MigrationFailed)?
            .filter(|anchor| {
                anchor.covered_through.message_id.as_lossless() == &job.requested_through_message_id
                    && anchor.covered_through.seq.get() == job.requested_through_seq
            })
    } else {
        None
    };
    let fork_seq = snapshot
        .get::<SessionTable>(&super::key(session.as_lossless()))
        .map_err(|_| Failure::MigrationFailed)?
        .and_then(|row| row.fork_seq);
    let keep = input.keep_recent_messages.clamp(0, MAX_RECENT_MESSAGES) as usize + 1;
    let mut measured = History::new(keep);
    let mut previous = None::<(session_message::Info, Memory)>;
    model_history::each(
        &snapshot,
        session,
        Bound::Included(job.requested_through_seq),
        |entry| {
            measured.push(
                entry.seq,
                message_units(&entry.message),
                model_history::is_team_view(&entry.message),
            );
            let summary = entry
                .message
                .id()
                .as_lossless()
                .as_str()
                .is_some_and(|id| id.starts_with("msg_compaction_"))
                || fork_seq.is_some_and(|sequence| entry.seq <= sequence);
            if summary
                && let Some(memory) =
                    compaction_summary::checkpoint_memory(entry.seq, &entry.message)
            {
                previous = Some((entry.message, memory));
            }
            Ok(ControlFlow::Continue(()))
        },
    )
    .map_err(|_| Failure::MigrationFailed)?;
    let covered = previous
        .as_ref()
        .map_or(0, |(_, memory)| memory.through_sequence);
    let mut checkpoint = previous.as_ref().and_then(|(message, _)| {
        checkpoint_anchor.as_ref().map(|anchor| {
            Source::new(
                anchor.covered_through.message_id.clone(),
                covered,
                "checkpoint",
                Some(message),
                &message.encode(),
            )
        })
    });
    if checkpoint_anchor.is_some() && checkpoint.is_none() {
        return Err(Failure::ContextLimitUnresolved);
    }
    let mut guidance = skill_status::Guidance::carried(
        previous
            .as_ref()
            .map_or(&[][..], |(_, memory)| &memory.skill),
    );
    let mut material = Material {
        keep,
        fold_bytes: match input.max_manifest_bytes {
            0 => UNLIMITED_FOLD_BYTES,
            bytes => bytes / 2,
        },
        rows: 0,
        recent: VecDeque::new(),
        sources: VecDeque::new(),
        bytes: 0,
        peak: 0,
        memory: previous.as_ref().map(|(_, memory)| memory.clone()),
    };
    let mut covered_item = None;
    let mut bounded = checkpoint_anchor.is_some();
    let lower = previous
        .as_ref()
        .map_or(Bound::Unbounded, |_| Bound::Included(covered));
    let mut position = 0;
    let mut failure = None;
    if checkpoint_anchor.is_none() {
        history::visit(
            &snapshot,
            &job.session_id,
            lower,
            Bound::Included(job.requested_through_seq),
            IndexOrder::Ascending,
            |row, info| {
                let id = message_id(&row.id);
                let kind = row.type_.to_utf8().unwrap_or_default();
                bounded |= row.id == job.requested_through_message_id
                    && row.seq == job.requested_through_seq;
                let item = ContextItem {
                    message_id: id.clone(),
                    position,
                    terminal_seq: row.seq,
                    input_kind: kind.clone(),
                    digest: context_manifest::payload_digest(&row.data),
                    tokens: tokens(message_units(&info)),
                    dependency_group: None,
                    tool_call: None,
                    kind: ContextItemKind::Message,
                    ordinal: 0,
                    part_kind: String::new(),
                    execution_group: String::new(),
                    intermediate_kind: None,
                };
                position += 1;
                if let Some((message, _)) = &previous
                    && row.seq == covered
                {
                    checkpoint = Some(Source::new(
                        id,
                        covered,
                        "checkpoint",
                        Some(message),
                        &row.data,
                    ));
                    covered_item = Some(item);
                    return Ok(ControlFlow::Continue(()));
                }
                guidance.record(row.seq, &info);
                let source = Source::new(id, row.seq, &kind, Some(&info), &row.data);
                if let Err(error) = material.push(item, model_history::is_team_view(&info), source)
                {
                    failure = Some(error);
                    return Ok(ControlFlow::Break(()));
                }
                if material.rows > material.keep
                    && let Some((oldest, _)) = material.recent.front()
                {
                    guidance.advance(oldest.terminal_seq);
                }
                Ok(ControlFlow::Continue(()))
            },
        )
        .map_err(|_| Failure::MigrationFailed)?;
    }
    if let Some(failure) = failure {
        return Err(failure);
    }
    if !bounded {
        return Err(Failure::ContextLimitUnresolved);
    }
    let (recent, team_views): (Vec<_>, Vec<_>) = material.recent.into_iter().unzip();
    let initial_tail = select_tail(
        &recent.iter().collect::<Vec<_>>(),
        &team_views,
        input.keep_recent_messages.min(MAX_RECENT_MESSAGES),
        job.target_max_input_tokens.unwrap_or(0),
        input.overhead,
        input.token_ratio,
    )
    .min(material.sources.len().saturating_sub(1));
    let carried_bytes = match input.max_manifest_bytes {
        0 => UNLIMITED_FOLD_BYTES,
        bytes => bytes,
    } / 4;
    ycoding_store::analytics::operations::record(
        ycoding_store::analytics::operations::Metric::CompactionSourceBytes,
        material.peak as u64,
        ycoding_store::analytics::operations::Outcome::Ok,
    );
    Ok(Prepared {
        facts: Arc::new(Facts {
            recent,
            covered: covered_item,
            guidance,
            carried_bytes,
            history: measured,
            previous: material.memory,
            checkpoint_anchor,
            initial_tail,
            source: input.source,
        }),
        checkpoint,
        sources: material.sources.into(),
    })
}

fn prepare_tail(prepared: &Arc<Prepared>, tail: usize, automatic: bool) -> Option<Tail> {
    let count = prepared.sources.len() - tail;
    let checkpoint = if count == 0 && automatic {
        prepared.checkpoint.clone()
    } else {
        None
    };
    let last = match &checkpoint {
        Some(checkpoint) => checkpoint.clone(),
        None => prepared.sources[..count].last()?.clone(),
    };
    let facts = &prepared.facts;
    let required_skills = facts.guidance.at(last.terminal_seq, facts.carried_bytes);
    Some(Tail {
        prepared: prepared.clone(),
        count,
        checkpoint,
        last,
        required_skills,
    })
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Failure> {
    crate::exec::spawn_blocking(work)
        .await
        .map_err(|_| Failure::MigrationFailed)
}

type Attempt = (usize, String);

pub struct Draft {
    store: Service,
    preparation: Preparation,
    facts: Arc<Facts>,
    loaded: Mutex<Option<Arc<Prepared>>>,
    job: Job,
    session: session::Id,
    policy: Resolved,
    max_input_tokens: i64,
    token_ratio: f64,
    overhead_tokens: i64,
    accepts: Accepts,
    live_state: LoadLiveState,
    ready: Option<Attempt>,
    later: Vec<usize>,
    finished: Mutex<Option<Finished>>,
}

/// A checked summary, reused while the texts it must contain stay the same.
#[derive(Clone)]
struct Finished {
    required_texts: Vec<String>,
    tail: usize,
    last: Last,
    summary: String,
}

/// The newest message a summary covers.
#[derive(Clone)]
struct Last {
    message_id: session_message::Id,
    seq: i64,
    digest: String,
}

pub async fn manifest(input: Input<'_, '_>) -> Result<Manifest, Failure> {
    draft(input).await?.finish().await
}

pub async fn draft(input: Input<'_, '_>) -> Result<Draft, Failure> {
    let job = input.job.clone();
    let session = session::Id::new(
        job.session_id
            .to_utf8()
            .map_err(|_| Failure::MigrationFailed)?,
    )
    .map_err(|_| Failure::MigrationFailed)?;
    let token_ratio = if input.token_ratio.is_finite() {
        input.token_ratio.max(1.0)
    } else {
        1.0
    };
    let overhead_tokens = input.overhead_tokens.max(0);
    let target = job.target_max_input_tokens.unwrap_or(0);
    if target <= 0 {
        return Err(Failure::ContextLimitUnresolved);
    }
    let mut helper = input.generate.map(|generate| (generate, input.rank));
    let max_input_tokens = helper.and(input.helper_input_tokens).unwrap_or(target);
    let (preparation, prepared) = {
        let store = input.store.clone();
        let job = job.clone();
        let session = session.clone();
        let source = projector::random_event_id()
            .map_err(|_| Failure::MigrationFailed)?
            .as_lossless()
            .clone();
        let (watched, token) = (job.clone(), source.clone());
        let watching = store
            .client
            .submit(move |tx| {
                let leased = super::compaction_job::leased(tx, &watched)?;
                if leased {
                    watch_source(
                        tx,
                        &watched.session_id,
                        &token,
                        watched.requested_through_seq,
                        0,
                    )?;
                }
                Ok(leased)
            })
            .map_err(|_| Failure::MigrationFailed)?
            .await
            .map_err(|_| Failure::MigrationFailed)?;
        if !watching {
            return Err(Failure::Superseded);
        }
        let preparation = Preparation {
            source,
            keep_recent_messages: input.policy.keep_recent_messages,
            max_manifest_bytes: input.policy.max_manifest_bytes.max(0) as usize,
            overhead: scale_tokens(overhead_tokens, token_ratio),
            token_ratio,
        };
        let reading = preparation.clone();
        let prepared = blocking(move || prepare(&store, &job, &session, reading)).await??;
        (preparation, Arc::new(prepared))
    };
    let facts = prepared.facts.clone();
    let accepts: Accepts = {
        let facts = facts.clone();
        Arc::new(move |summary, through| {
            scale_tokens(
                facts
                    .history
                    .retained_tokens(summary, through)
                    .saturating_add(overhead_tokens),
                token_ratio,
            ) < scale_tokens(
                facts.history.input_tokens().saturating_add(overhead_tokens),
                token_ratio,
            )
        })
    };
    let mut later = vec![0];
    if facts.initial_tail > 0 {
        later.push(facts.initial_tail);
    }
    let mut draft = Draft {
        store: input.store.clone(),
        preparation,
        facts,
        loaded: Mutex::new(Some(prepared)),
        job,
        session,
        policy: *input.policy,
        max_input_tokens,
        token_ratio,
        overhead_tokens,
        accepts,
        live_state: input.live_state,
        ready: None,
        later,
        finished: Mutex::default(),
    };
    while draft.ready.is_none() {
        let Some(tail) = draft.later.pop() else {
            return Err(Failure::ContextLimitUnresolved);
        };
        draft.ready = draft.attempt(tail, &mut helper).await?;
    }
    Ok(draft)
}

impl Draft {
    pub async fn current(&self, store: &Service) -> Result<Option<LosslessString>, Failure> {
        let store = store.clone();
        let session = self.job.session_id.clone();
        let source = self.facts.source.clone();
        blocking(move || {
            let row = store
                .client
                .snapshot()?
                .get::<KvTable>(&super::key(&source_key(&session)))?;
            Ok::<_, ycoding_store::Error>(source_holds(row, &source).then_some(source))
        })
        .await?
        .map_err(|_| Failure::MigrationFailed)
    }

    async fn attempt(
        &self,
        tail: usize,
        helper: &mut Option<(Generate<'_>, Option<Rank<'_>>)>,
    ) -> Result<Option<Attempt>, Failure> {
        let Some(state) = self.tail(tail).await? else {
            return Ok(None);
        };
        let run = Run::new(state.clone(), self.plan(&state));
        let candidate = match helper.take() {
            Some((generate, rank)) => {
                let Some(run) = run else {
                    return Ok(None);
                };
                let deadline = self.policy.helper_deadline(std::time::Instant::now());
                compaction_summary::generate(run, generate, rank, deadline).await?
            }
            None => blocking(move || run.and_then(compaction_summary::generate_local)).await?,
        };
        Ok(candidate.map(|candidate| (tail, candidate)))
    }

    /// Drops the messages; what is needed later is read again.
    pub fn unload(&self) {
        self.loaded
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
    }

    async fn loaded(&self) -> Result<Arc<Prepared>, Failure> {
        let present = self
            .loaded
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        if let Some(prepared) = present {
            return Ok(prepared);
        }
        let (store, job, session) = (self.store.clone(), self.job.clone(), self.session.clone());
        let preparation = self.preparation.clone();
        let prepared =
            Arc::new(blocking(move || prepare(&store, &job, &session, preparation)).await??);
        *self
            .loaded
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(prepared.clone());
        Ok(prepared)
    }

    async fn tail(&self, tail: usize) -> Result<Option<Arc<Tail>>, Failure> {
        let prepared = self.loaded().await?;
        let automatic = automatic(&self.job);
        Ok(blocking(move || prepare_tail(&prepared, tail, automatic))
            .await?
            .map(Arc::new))
    }

    fn plan(&self, state: &Tail) -> Arc<Plan> {
        Arc::new(Plan {
            max_calls: self.policy.max_internal_passes,
            max_bytes: self.policy.max_manifest_bytes.max(0) as usize,
            max_input_tokens: self.max_input_tokens,
            accepts: self.accepts.clone(),
            required_skills: state.required_skills.clone(),
            previous: self.facts.previous.clone(),
        })
    }

    pub async fn finish(&self) -> Result<Manifest, Failure> {
        let live = {
            let (load, session) = (self.live_state.clone(), self.session.clone());
            blocking(move || load(&session)).await??
        };
        let kept = self
            .finished
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
            .filter(|finished| finished.required_texts == live.required_texts);
        let finished = match kept {
            Some(finished) => finished,
            None => {
                let finished = self.checked(&live.required_texts).await?;
                *self
                    .finished
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = Some(finished.clone());
                finished
            }
        };
        let (job, facts) = (self.job.clone(), self.facts.clone());
        let scale = TokenScale {
            ratio: self.token_ratio,
            overhead_tokens: self.overhead_tokens,
        };
        blocking(move || {
            validate(
                &facts,
                &job,
                finished.tail,
                &finished.last,
                live,
                &finished.summary,
                scale,
            )
        })
        .await?
    }

    async fn checked(&self, required_texts: &[String]) -> Result<Finished, Failure> {
        let mut ready = self.ready.clone();
        let mut later = self.later.clone();
        loop {
            let (tail, candidate) = match ready.take() {
                Some(ready) => ready,
                None => {
                    let Some(tail) = later.pop() else {
                        return Err(Failure::ContextLimitUnresolved);
                    };
                    ready = self.attempt(tail, &mut None).await?;
                    continue;
                }
            };
            let Some(state) = self.tail(tail).await? else {
                continue;
            };
            let plan = self.plan(&state);
            let last = Last {
                message_id: state.last.message_id.clone(),
                seq: state.last.terminal_seq,
                digest: state.last.digest.clone(),
            };
            let required = required_texts.to_vec();
            let summary = blocking(move || {
                compaction_summary::finalize(state.sources(), &plan.settings(required), &candidate)
            })
            .await?;
            if let Some(summary) = summary {
                return Ok(Finished {
                    required_texts: required_texts.to_vec(),
                    tail,
                    last,
                    summary,
                });
            }
        }
    }
}

type Binding = (
    Option<LosslessString>,
    Option<ycoding_schema::model::Ref>,
    Option<ycoding_schema::session_event::ProfileBinding>,
);

fn binding(row: &ycoding_store::session::Session) -> Result<Binding, ycoding_store::Error> {
    Ok((
        row.agent.clone(),
        row.model.as_ref().map(|model| model.domain()).transpose()?,
        row.profile_binding
            .as_ref()
            .map(|binding| binding.domain())
            .transpose()?,
    ))
}

pub type GuardrailSequence = Arc<dyn Fn(&session::Id) -> Option<u64> + Send + Sync>;

/// Holds the agent, model and profile read now and the protected state the manifest was built from.
pub fn fence(
    store: &Service,
    id: &session::Id,
    guardrails: GuardrailSequence,
) -> Result<Fence, ycoding_store::Error> {
    let owner = super::key(id.as_lossless());
    let bound = store
        .client
        .snapshot()?
        .get::<SessionTable>(&owner)?
        .as_ref()
        .map(binding)
        .transpose()?;
    let id = id.clone();
    Ok(Arc::new(move |tx, manifest| {
        let current = tx
            .get::<SessionTable>(&owner)?
            .as_ref()
            .map(binding)
            .transpose()?;
        if current.is_none() || current != bound {
            return Ok(false);
        }
        if let Some(entry) = manifest
            .protected_state
            .iter()
            .find(|entry| entry.source == ProtectedStateSource::Guardrails)
        {
            let root = super::family::root(
                &mut super::family::Reader::Transaction(tx),
                id.as_lossless(),
            )?
            .and_then(|root| session::Id::new(root).ok());
            let sequence = root.and_then(|root| guardrails(&root));
            if sequence.and_then(|sequence| i64::try_from(sequence).ok())
                != Some(entry.revision.get())
            {
                return Ok(false);
            }
        }
        super::live_state::unchanged_in(tx, &id, &manifest.protected_state)
    }))
}

fn automatic(job: &Job) -> bool {
    job.trigger.as_str() != Some("manual")
}

struct TokenScale {
    ratio: f64,
    overhead_tokens: i64,
}

fn validate(
    prepared: &Facts,
    job: &Job,
    tail: usize,
    last: &Last,
    live: LiveState,
    summary: &str,
    scale: TokenScale,
) -> Result<Manifest, Failure> {
    let summary_through = last.seq;
    let input_tokens = scale_tokens(
        prepared
            .history
            .input_tokens()
            .saturating_add(scale.overhead_tokens),
        scale.ratio,
    );
    let retained_tokens = scale_tokens(
        prepared
            .history
            .retained_tokens(summary, summary_through)
            .saturating_add(scale.overhead_tokens),
        scale.ratio,
    );
    if let Some(anchor) = &prepared.checkpoint_anchor {
        if retained_tokens >= input_tokens {
            return Err(Failure::ContextLimitUnresolved);
        }
        return Ok(Manifest {
            base_context_revision: NonNegativeInt::new(job.base_context_revision)
                .map_err(|_| Failure::MigrationFailed)?,
            covered_through: anchor.covered_through.clone(),
            protected_state: live.protected_state,
            exclusions: Vec::new(),
            summary: Some(RollingSummary {
                text: summary.into(),
                ..anchor.clone()
            }),
            remote: None,
            remote_item: None,
            input_tokens,
            retained_tokens,
        });
    }
    let items = match prepared.recent.len().checked_sub(tail + 1) {
        Some(first) => prepared.recent[first..].to_vec(),
        None => Vec::from_iter(prepared.covered.clone()),
    };
    let covered_through = CoveredThrough {
        message_id: message_id(&job.requested_through_message_id),
        seq: NonNegativeInt::new(job.requested_through_seq)
            .map_err(|_| Failure::MigrationFailed)?,
    };
    let evidence = RuntimeEvidence {
        base_context_revision: job.base_context_revision,
        covered_through: covered_through.clone(),
        settlements: Vec::new(),
        authorities: Vec::new(),
        resource_authorities: Vec::new(),
        tool_results: Vec::new(),
        recent_tail: items[items.len() - tail..]
            .iter()
            .map(context_manifest::selector)
            .collect(),
        items,
        protected_targets: Vec::new(),
        provider_links: Vec::new(),
        protected_state: Vec::new(),
    };
    let validated = context_manifest::validate(&ValidationInput {
        candidate: Candidate {
            base_context_revision: NonNegativeInt::new(job.base_context_revision)
                .map_err(|_| Failure::MigrationFailed)?,
            covered_through: covered_through.clone(),
            protected_state: live.protected_state.clone(),
            exclusions: Vec::new(),
        },
        evidence: RuntimeEvidence {
            protected_state: live.protected_state,
            ..evidence
        },
        summary: Some(RollingSummary {
            text: summary.into(),
            covered_through: CoveredThrough {
                message_id: last.message_id.clone(),
                seq: NonNegativeInt::new(summary_through).map_err(|_| Failure::MigrationFailed)?,
            },
            digest: last.digest.as_str().into(),
        }),
        model_tokens: Some(ModelTokens {
            before: input_tokens,
            after: retained_tokens,
        }),
    });
    match validated {
        Ok(manifest) => Ok(manifest),
        Err(issues)
            if issues
                .iter()
                .any(|issue| issue.code == context_manifest::IssueCode::ProtectedStateChanged) =>
        {
            Err(Failure::ProtectedStateChanged)
        }
        Err(issues)
            if issues
                .iter()
                .all(|issue| issue.code == context_manifest::IssueCode::NoTokenReduction) =>
        {
            Err(Failure::ContextLimitUnresolved)
        }
        Err(_) => Err(Failure::InvalidManifest),
    }
}

fn select_tail(
    uncovered: &[&ContextItem],
    is_team_view: &[bool],
    keep_recent_messages: i64,
    target: i64,
    overhead: i64,
    token_ratio: f64,
) -> usize {
    let max_tail = (keep_recent_messages.max(0) as usize).min(uncovered.len().saturating_sub(1));
    let tail_budget = (target / 2).min(target - target / 4 - overhead);
    let mut kept_tokens = 0_i64;
    let mut kept = 0_usize;
    let mut saw_team_view = false;
    for (item, &team_view) in uncovered
        .iter()
        .zip(is_team_view.iter())
        .rev()
        .take(max_tail)
    {
        let item_tokens = if team_view {
            if saw_team_view {
                0
            } else {
                saw_team_view = true;
                scale_tokens(item.tokens.max(0), token_ratio)
            }
        } else {
            scale_tokens(item.tokens.max(0), token_ratio)
        };
        let next = kept_tokens.saturating_add(item_tokens);
        if next > tail_budget {
            break;
        }
        kept_tokens = next;
        kept += 1;
    }
    kept
}

fn message_id(id: &LosslessString) -> session_message::Id {
    session_message::Id::new(id.to_utf8().unwrap_or_default())
        .expect("stored message identities are valid")
}

#[cfg(test)]
mod tests {
    use super::History;
    use crate::session::context_pressure::estimate_json;
    use ycoding_schema::{DomainDecode, JsonValue, parse_json};

    #[test]
    fn retained_tokens_match_the_serialized_array_estimate_for_every_boundary() {
        let values = [
            r#"{"text":"héllo 日本語 \"quoted\" \n line","time":{"created":1}}"#,
            r#"{"type":"media","data":"data:image/png;base64,QUJD","name":"img"}"#,
            r#""plain string""#,
            r#"[1,2,{"a":null,"b":true}]"#,
            r#"{"data":"data:text/plain;base64,AAAA","x":"😀"}"#,
        ]
        .map(|text| parse_json(text).unwrap());
        let entries = [(1, 1), (2, 3), (3, 0), (4, 2), (5, 4)]
            .map(|(seq, index): (i64, usize)| (seq, values[index].clone()));
        let measured = |keep: usize| {
            let mut history = History::new(keep);
            for (seq, value) in &entries {
                history.push(*seq, super::json_units(value), false);
            }
            history
        };
        let history = measured(5);
        let everything = JsonValue::Array(entries.iter().map(|(_, value)| value.clone()).collect());
        assert_eq!(history.input_tokens(), estimate_json(&everything));
        assert_eq!(measured(2).input_tokens(), history.input_tokens());
        assert_eq!(
            History::new(1).input_tokens(),
            estimate_json(&JsonValue::Array(Vec::new()))
        );
        let checkpoint = parse_json(r#"{"text":"checkpoint ✓","id":"msg_compaction_0"}"#).unwrap();
        for through in 0..=6 {
            let mut expected = vec![checkpoint.clone()];
            let retained = entries
                .iter()
                .filter(|(seq, _)| *seq > through)
                .cloned()
                .collect::<Vec<_>>();
            expected.extend(retained.into_iter().map(|(_, value)| value));
            assert_eq!(
                history.retained_with(&checkpoint, through),
                estimate_json(&JsonValue::Array(expected)),
                "through {through}"
            );
        }
        assert_eq!(
            measured(2).retained_with(&checkpoint, 3),
            history.retained_with(&checkpoint, 3)
        );
    }

    #[test]
    fn large_recent_messages_are_folded_before_they_exceed_the_budget() {
        let mut material = super::Material {
            keep: 1_001,
            fold_bytes: super::UNLIMITED_FOLD_BYTES,
            rows: 0,
            recent: Default::default(),
            sources: Default::default(),
            bytes: 0,
            peak: 0,
            memory: None,
        };
        let mut largest = 0;
        let data = parse_json(&format!(
            r#"{{"type":"synthetic","id":"msg_long","text":"{}","time":{{"created":1}}}}"#,
            "word ".repeat(2_000)
        ))
        .unwrap();
        let message = super::session_message::Info::decode(&data).unwrap();
        let source =
            super::Source::new(message.id().clone(), 0, "synthetic", Some(&message), &data);
        for seq in 0..2_000 {
            let id = super::session_message::Id::new(format!("msg_{seq}")).unwrap();
            let mut source = source.clone();
            source.message_id = id.clone();
            source.terminal_seq = seq;
            largest = largest.max(source.bytes());
            let item = super::ContextItem {
                message_id: id,
                position: seq,
                terminal_seq: seq,
                input_kind: "synthetic".into(),
                digest: String::new(),
                tokens: 1,
                dependency_group: None,
                tool_call: None,
                kind: super::ContextItemKind::Message,
                ordinal: 0,
                part_kind: String::new(),
                execution_group: String::new(),
                intermediate_kind: None,
            };
            assert!(material.push(item, false, source).is_ok());
            assert!(material.bytes <= super::SOURCE_BYTES);
        }
        assert!(material.peak <= super::SOURCE_BYTES + largest);
        assert!(material.sources.len() < 2_000);
        assert_eq!(material.sources.back().unwrap().terminal_seq, 1_999);
        assert!(material.memory.is_some());
    }
}
