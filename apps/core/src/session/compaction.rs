use super::{
    compaction_policy::Resolved,
    compaction_summary::{self, Accepts, Generate, Plan, Run, Source, SourceSet},
    context_manifest::{
        self, Candidate, ContextItem, ContextItemKind, CoveredThrough, Manifest, ModelTokens,
        ProtectedStateEntry, RollingSummary, RuntimeEvidence, ValidationInput,
    },
    context_pressure::{estimate_json, scale_tokens, strip_media},
    model_history::{self, checkpoint_entry},
    skill_status,
    store::Service,
    summary_toon::Memory,
};
use std::{ops::Bound, sync::Arc};
use ycoding_schema::{
    DomainEncode, JsonValue, LosslessString, schema::NonNegativeInt, session, session_compaction,
    session_message, session_skill_status::State, stringify_json,
};
use ycoding_store::{
    IndexOrder, Snapshot,
    session::{Job, SessionTable},
};

type Failure = session_compaction::FailureCode;

#[derive(Default)]
pub struct LiveState {
    pub required_texts: Vec<String>,
    pub protected_state: Vec<ProtectedStateEntry>,
}

pub type LoadLiveState = Arc<dyn Fn(&session::Id) -> Result<LiveState, Failure> + Send + Sync>;

pub const TAIL_BUDGET_PERCENT: i64 = 20;

pub struct Input<'a, 'g> {
    pub store: &'a Service,
    pub job: &'a Job,
    pub policy: &'a Resolved,
    pub helper_context_window: Option<i64>,
    pub context_window: i64,
    pub token_ratio: f64,
    pub overhead_tokens: i64,
    pub generate: Option<Generate<'g>>,
    pub live_state: LoadLiveState,
}

struct History {
    seqs: Vec<i64>,
    units: Vec<usize>,
    team_views: Vec<bool>,
    input_tokens: i64,
}

fn tokens(units: usize) -> i64 {
    ((units as f64 / 4.0) + 0.5).floor() as i64
}

fn json_units(value: &JsonValue) -> usize {
    stringify_json(&strip_media(value)).encode_utf16().count()
}

impl History {
    fn new(entries: impl Iterator<Item = (i64, JsonValue, bool)>) -> Self {
        let mut measured = entries
            .map(|(seq, value, team_view)| (seq, json_units(&value), team_view))
            .collect::<Vec<_>>();
        measured.sort_by_key(|(seq, _, _)| *seq);
        let total_units = measured.iter().map(|(_, units, _)| *units).sum::<usize>();
        let input_units = 2 + total_units + measured.len().saturating_sub(1);
        Self {
            seqs: measured.iter().map(|(seq, _, _)| *seq).collect(),
            units: measured.iter().map(|(_, units, _)| *units).collect(),
            team_views: measured
                .iter()
                .map(|(_, _, team_view)| *team_view)
                .collect(),
            input_tokens: tokens(input_units),
        }
    }

    fn retained_with(&self, checkpoint: &JsonValue, through: i64) -> i64 {
        let first = self.seqs.partition_point(|seq| *seq <= through);
        let newest_team_view = (first..self.seqs.len())
            .rev()
            .find(|&index| self.team_views[index]);
        let mut retained_units = 0_usize;
        let mut retained_count = 0_usize;
        for index in first..self.seqs.len() {
            if self.team_views[index] && Some(index) != newest_team_view {
                continue;
            }
            retained_units += self.units[index];
            retained_count += 1;
        }
        tokens(2 + json_units(checkpoint) + retained_units + retained_count)
    }

    fn retained_tokens(&self, summary: &str, through: i64) -> i64 {
        let checkpoint =
            checkpoint_entry(through, summary.into(), &"0".repeat(64), 1_000_000_000_000)
                .expect("checkpoint entry has a valid synthetic identity");
        self.retained_with(&checkpoint.message.encode(), through)
    }
}

struct Prepared {
    items: Vec<ContextItem>,
    decoded: Vec<(i64, session_message::Info)>,
    history: History,
    previous: Option<Memory>,
    checkpoint: Option<Source>,
    checkpoint_anchor: Option<RollingSummary>,
    initial_tail: usize,
    sources: Vec<Source>,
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

fn prepare(
    store: &Service,
    job: &Job,
    session: &session::Id,
    keep_recent_messages: i64,
    context_window: i64,
    token_ratio: f64,
) -> Result<Prepared, Failure> {
    let snapshot = store
        .client
        .snapshot()
        .map_err(|_| Failure::MigrationFailed)?;
    let checkpoint_anchor = if job.trigger.as_str() == Some("mandatory") {
        model_history::checkpoint_source(&snapshot, session)
            .map_err(|_| Failure::MigrationFailed)?
            .filter(|anchor| {
                anchor.covered_through.message_id.as_lossless() == &job.requested_through_message_id
                    && anchor.covered_through.seq.get() == job.requested_through_seq
            })
    } else {
        None
    };
    let rows = if checkpoint_anchor.is_some() {
        Vec::new()
    } else {
        let rows = rows_through(&snapshot, job).map_err(|_| Failure::MigrationFailed)?;
        if !rows.iter().any(|row| {
            row.id == job.requested_through_message_id && row.seq == job.requested_through_seq
        }) {
            return Err(Failure::ContextLimitUnresolved);
        }
        rows
    };
    let items = rows
        .iter()
        .enumerate()
        .map(|(position, row)| ContextItem {
            message_id: message_id(&row.id),
            position: position as i64,
            terminal_seq: row.seq,
            input_kind: row.type_.to_utf8().unwrap_or_default(),
            payload: row.data.clone(),
            tokens: estimate_json(&row.data),
            dependency_group: None,
            tool_call: None,
            kind: ContextItemKind::Message,
            ordinal: 0,
            part_kind: String::new(),
            execution_group: String::new(),
            intermediate_kind: None,
        })
        .collect::<Vec<_>>();
    let decoded = rows
        .iter()
        .filter_map(|row| row.info().ok().map(|info| (row.seq, info)))
        .collect::<Vec<_>>();
    let selected_before = model_history::select(&snapshot, session)
        .map_err(|_| Failure::MigrationFailed)?
        .into_iter()
        .filter(|entry| entry.seq <= job.requested_through_seq)
        .collect::<Vec<_>>();
    let fork_seq = snapshot
        .get::<SessionTable>(&super::key(session.as_lossless()))
        .map_err(|_| Failure::MigrationFailed)?
        .and_then(|row| row.fork_seq);
    let previous = selected_before
        .iter()
        .filter(|entry| {
            entry
                .message
                .id()
                .as_lossless()
                .as_str()
                .is_some_and(|id| id.starts_with("msg_compaction_"))
                || fork_seq.is_some_and(|sequence| entry.seq <= sequence)
        })
        .filter_map(|entry| {
            compaction_summary::checkpoint_memory(entry.seq, &entry.message)
                .map(|memory| (entry, memory))
        })
        .next_back();
    let covered = previous
        .as_ref()
        .map_or(0, |(_, memory)| memory.through_sequence);
    let checkpoint = previous.as_ref().and_then(|(entry, _)| {
        let item = items.iter().find(|item| item.terminal_seq == covered);
        let (id, payload) = if let Some(anchor) = &checkpoint_anchor {
            (
                anchor.covered_through.message_id.clone(),
                entry.message.encode(),
            )
        } else {
            let item = item?;
            (item.message_id.clone(), item.payload.clone())
        };
        Some(Source::new(
            id,
            covered,
            "checkpoint",
            Some(&entry.message),
            &payload,
        ))
    });
    if checkpoint_anchor.is_some() && checkpoint.is_none() {
        return Err(Failure::ContextLimitUnresolved);
    }
    let first = items.partition_point(|item| item.terminal_seq <= covered);
    let uncovered = &items[first..];
    let uncovered_team_views = uncovered
        .iter()
        .map(|item| {
            decoded
                .binary_search_by_key(&item.terminal_seq, |(seq, _)| *seq)
                .ok()
                .is_some_and(|index| model_history::is_team_view(&decoded[index].1))
        })
        .collect::<Vec<_>>();
    let initial_tail = select_tail(
        &uncovered.iter().collect::<Vec<_>>(),
        &uncovered_team_views,
        job.trigger.as_str(),
        keep_recent_messages,
        context_window,
        job.target_max_input_tokens.unwrap_or(0),
        token_ratio,
    );
    let sources = uncovered
        .iter()
        .map(|item| {
            Source::new(
                item.message_id.clone(),
                item.terminal_seq,
                &item.input_kind,
                decoded
                    .binary_search_by_key(&item.terminal_seq, |(seq, _)| *seq)
                    .ok()
                    .map(|index| &decoded[index].1),
                &item.payload,
            )
        })
        .collect::<Vec<_>>();
    let history = History::new(selected_before.iter().map(|entry| {
        (
            entry.seq,
            entry.message.encode(),
            model_history::is_team_view(&entry.message),
        )
    }));
    Ok(Prepared {
        items,
        decoded,
        history,
        previous: previous.map(|(_, memory)| memory),
        checkpoint,
        checkpoint_anchor,
        initial_tail,
        sources,
    })
}

fn prepare_tail(prepared: &Arc<Prepared>, tail: usize, mandatory: bool) -> Option<Tail> {
    let count = prepared.sources.len() - tail;
    let checkpoint = if count == 0 && mandatory {
        prepared.checkpoint.clone()
    } else {
        None
    };
    let last = match &checkpoint {
        Some(checkpoint) => checkpoint.clone(),
        None => prepared.sources[..count].last()?.clone(),
    };
    let end = prepared
        .decoded
        .partition_point(|(seq, _)| *seq <= last.terminal_seq);
    let required_skills = if checkpoint.is_some() {
        prepared.previous.as_ref()?.skill.clone()
    } else {
        skill_status::list(
            &prepared.decoded[..end]
                .iter()
                .map(|(_, info)| info.clone())
                .collect::<Vec<_>>(),
            &[],
        )
        .into_iter()
        .filter(|skill| skill.state == State::Active)
        .map(|skill| {
            compaction_summary::skill_text(
                &text(&skill.name),
                &text(&skill.id),
                &text(&skill.activated_by),
                &text(skill.activation_message_id.as_lossless()),
                &text(&skill.content),
            )
        })
        .collect::<Vec<_>>()
    };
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

pub async fn manifest(input: Input<'_, '_>) -> Result<Manifest, Failure> {
    let job = input.job;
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
    let context_window = input.context_window;
    let prepared = {
        let store = input.store.clone();
        let job = job.clone();
        let session = session.clone();
        let keep_recent = input.policy.keep_recent_messages;
        Arc::new(
            blocking(move || {
                prepare(
                    &store,
                    &job,
                    &session,
                    keep_recent,
                    context_window,
                    token_ratio,
                )
            })
            .await??,
        )
    };
    let max_input_tokens = match input.generate {
        Some(_) => {
            let target = job.target_max_input_tokens.unwrap_or(0);
            input
                .helper_context_window
                .filter(|window| *window > 0)
                .map_or(target, |window| {
                    target.min(
                        window
                            - input.policy.context_safety_margin_tokens
                            - input.policy.reserved_output_tokens.max(0),
                    )
                })
        }
        None => job.target_max_input_tokens.unwrap_or(0),
    };
    if max_input_tokens <= 0 {
        return Err(Failure::ContextLimitUnresolved);
    }
    let tails = if prepared.initial_tail > 0 {
        vec![prepared.initial_tail, 0]
    } else {
        vec![0]
    };
    let accepts: Accepts = {
        let prepared = prepared.clone();
        Arc::new(move |summary, through| {
            scale_tokens(
                prepared
                    .history
                    .retained_tokens(summary, through)
                    .saturating_add(overhead_tokens),
                token_ratio,
            ) < scale_tokens(
                prepared
                    .history
                    .input_tokens
                    .saturating_add(overhead_tokens),
                token_ratio,
            )
        })
    };
    let mandatory = job.trigger.as_str() == Some("mandatory");
    let mut live: Option<LiveState> = None;
    let mut built = None;
    let mut helper = input.generate;
    for tail in tails {
        let Some(state) = ({
            let prepared = prepared.clone();
            blocking(move || prepare_tail(&prepared, tail, mandatory)).await?
        }) else {
            continue;
        };
        let state = Arc::new(state);
        let plan = Arc::new(Plan {
            max_calls: input.policy.max_internal_passes,
            max_bytes: input.policy.max_manifest_bytes.max(0) as usize,
            max_input_tokens,
            accepts: accepts.clone(),
            required_skills: state.required_skills.clone(),
            previous: prepared.previous.clone(),
        });
        let local = || {
            let run = Run::new(state.clone(), plan.clone());
            blocking(move || run.and_then(compaction_summary::generate_local))
        };
        let candidate = match helper.take() {
            Some(attempt) => {
                let Some(run) = Run::new(state.clone(), plan.clone()) else {
                    continue;
                };
                let deadline = (input.policy.timeout_seconds > 0).then(|| {
                    std::time::Instant::now()
                        + std::time::Duration::from_secs(input.policy.timeout_seconds as u64)
                });
                compaction_summary::generate(run, attempt, deadline).await?
            }
            None => local().await?,
        };
        let Some(candidate) = candidate else {
            continue;
        };
        if live.is_none() {
            let load = input.live_state.clone();
            let session = session.clone();
            live = Some(blocking(move || load(&session)).await??);
        }
        let required_texts = live
            .as_ref()
            .expect("live state loaded")
            .required_texts
            .clone();
        let finalized = {
            let (state, plan) = (state.clone(), plan.clone());
            blocking(move || {
                compaction_summary::finalize(
                    state.sources(),
                    &plan.settings(required_texts),
                    &candidate,
                )
            })
            .await?
        };
        if let Some(summary) = finalized {
            built = Some((tail, state, summary));
            break;
        }
    }
    let Some((tail, state, summary)) = built else {
        return Err(Failure::ContextLimitUnresolved);
    };
    let live = live.expect("live state loaded before finalization");
    let job = job.clone();
    blocking(move || {
        validate(
            &state.prepared,
            &job,
            tail,
            &state.last,
            live,
            &summary,
            TokenScale {
                ratio: token_ratio,
                overhead_tokens,
            },
        )
    })
    .await?
}

struct TokenScale {
    ratio: f64,
    overhead_tokens: i64,
}

fn validate(
    prepared: &Prepared,
    job: &Job,
    tail: usize,
    last: &Source,
    live: LiveState,
    summary: &str,
    scale: TokenScale,
) -> Result<Manifest, Failure> {
    let summary_through = last.terminal_seq;
    let input_tokens = scale_tokens(
        prepared
            .history
            .input_tokens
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
    let covered_through = CoveredThrough {
        message_id: message_id(&job.requested_through_message_id),
        seq: NonNegativeInt::new(job.requested_through_seq)
            .map_err(|_| Failure::MigrationFailed)?,
    };
    let evidence = RuntimeEvidence {
        base_context_revision: job.base_context_revision,
        covered_through: covered_through.clone(),
        items: prepared.items.clone(),
        settlements: Vec::new(),
        authorities: Vec::new(),
        resource_authorities: Vec::new(),
        tool_results: Vec::new(),
        recent_tail: prepared.items[prepared.items.len() - tail..]
            .iter()
            .map(context_manifest::selector)
            .collect(),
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
    trigger: Option<&str>,
    keep_recent_messages: i64,
    context_window: i64,
    target_max_input_tokens: i64,
    token_ratio: f64,
) -> usize {
    if trigger == Some("mandatory") {
        return 0;
    }
    let max_tail = (keep_recent_messages.max(0) as usize).min(uncovered.len().saturating_sub(1));
    if max_tail == 0 || (context_window <= 0 && target_max_input_tokens <= 0) {
        return max_tail;
    }
    let tail_budget = if context_window > 0 {
        context_window * TAIL_BUDGET_PERCENT / 100
    } else {
        target_max_input_tokens * TAIL_BUDGET_PERCENT / 70
    };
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
        if kept > 0 && next > tail_budget {
            break;
        }
        kept_tokens = next;
        kept += 1;
    }
    kept
}

fn rows_through(
    snapshot: &Snapshot,
    job: &Job,
) -> Result<Vec<ycoding_store::session::Message>, ycoding_store::Error> {
    let mut rows = Vec::new();
    let mut after = None;
    loop {
        let page = ycoding_store::session::messages(
            snapshot,
            &job.session_id,
            Bound::Unbounded,
            Bound::Included(job.requested_through_seq),
            IndexOrder::Ascending,
            after.as_ref(),
            128,
        )?;
        let Some(last) = page.last() else {
            return Ok(rows);
        };
        after = Some(last.cursor.clone());
        rows.extend(page.into_iter().map(|entry| entry.record));
    }
}

fn message_id(id: &LosslessString) -> session_message::Id {
    session_message::Id::new(id.to_utf8().unwrap_or_default())
        .expect("stored message identities are valid")
}

fn text(value: &LosslessString) -> String {
    value.to_utf8().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::History;
    use crate::session::context_pressure::estimate_json;
    use ycoding_schema::{JsonValue, parse_json};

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
        let entries = [(3, 0), (1, 1), (4, 2), (2, 3), (5, 4)]
            .map(|(seq, index): (i64, usize)| (seq, values[index].clone()));
        let history = History::new(
            entries
                .iter()
                .map(|(seq, value)| (*seq, value.clone(), false)),
        );
        let everything = JsonValue::Array(entries.iter().map(|(_, value)| value.clone()).collect());
        assert_eq!(history.input_tokens, estimate_json(&everything));
        assert_eq!(
            History::new(std::iter::empty()).input_tokens,
            estimate_json(&JsonValue::Array(Vec::new()))
        );
        let checkpoint = parse_json(r#"{"text":"checkpoint ✓","id":"msg_compaction_0"}"#).unwrap();
        for through in 0..=6 {
            let mut expected = vec![checkpoint.clone()];
            let mut retained = entries
                .iter()
                .filter(|(seq, _)| *seq > through)
                .cloned()
                .collect::<Vec<_>>();
            retained.sort_by_key(|(seq, _)| *seq);
            expected.extend(retained.into_iter().map(|(_, value)| value));
            assert_eq!(
                history.retained_with(&checkpoint, through),
                estimate_json(&JsonValue::Array(expected)),
                "through {through}"
            );
        }
    }
}
