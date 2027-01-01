use super::{
    Decision, Earlier, Needle, Next, PAGE_BYTES, Place, SEARCH_BYTES, Service,
    budget::Constraints as BudgetConstraints,
    budget::{Claim, Spend},
    earlier_message, edge,
    evidence::Source,
    excerpt::{self, Answer, Limit},
    key, message_sequence, snapshot_session, transcript, unavailable,
};
use crate::{
    session::{
        pending::input_origin,
        prompt_cache::{canonical_json, sha256},
        usage_attribution::Attribution,
    },
    tools::{
        code_mode::Cancellation,
        context::{Context, policy::LeafPolicy},
        registry::Failure,
    },
};
use futures_util::FutureExt;
use std::{
    ops::Bound,
    sync::{Arc, Mutex},
};
use ycoding_schema::{
    JsonValue, LosslessString, ObjectEncoder, session, session_message, stringify_json,
};
use ycoding_store::{
    Error, IndexOrder, IndexQuery, KeyPart, Snapshot,
    session::{AdmissionReceiptTable, MessageTable, Session},
    tuple_key,
};

pub(super) fn changed() -> Error {
    Error::Domain {
        kind: "history_changed",
        message: "The Session or its history changed during this lookup",
    }
}

pub(super) fn check(cancel: &Cancellation) -> Result<(), Error> {
    if cancel.is_cancelled() {
        return Err(Error::Domain {
            kind: "history_cancelled",
            message: "History lookup cancelled",
        });
    }
    Ok(())
}

fn failure(error: Error) -> Failure {
    match error {
        Error::Domain {
            kind: "history_cancelled",
            ..
        } => Failure::Cancelled,
        Error::Domain { message, .. } => Failure::message(message),
        error => Failure::Defect(error.to_string()),
    }
}

async fn current(context: &Context, policy: &LeafPolicy) -> Result<(), Failure> {
    let permitted = policy
        .permitted(context, "session_control", "history")
        .await;
    if context.cancellation.is_cancelled() || !context.is_current().await {
        return Err(Failure::Cancelled);
    }
    if !permitted {
        return Err(Failure::message("Session control denied"));
    }
    Ok(())
}

#[derive(Clone)]
pub(super) struct Scope {
    pub(super) id: session::Id,
    pub(super) assistant: session_message::Id,
    pub(super) step: i64,
    pub(super) request: i64,
    pub(super) research: bool,
    pub(super) framing: usize,
    pub(super) local: Option<Arc<Mutex<Spend>>>,
    output_bytes: usize,
    pub(super) input: Option<session_message::Id>,
    visibility: String,
    pub(super) agent: LosslessString,
    end: i64,
}

fn visibility(row: &Session) -> String {
    sha256(&stringify_json(
        &ObjectEncoder::new()
            .field("session", &row.id)
            .field("directory", &row.directory)
            .optional("workspace", &row.workspace_id)
            .field("project", &row.project_id)
            .optional("path", &row.path)
            .optional("fork", &row.fork_session_id)
            .optional("from", &row.fork_message_id)
            .optional("parent", &row.parent_id)
            .field("scope", &row.scope)
            .optional("origin", &row.origin)
            .optional("revert", &row.revert.as_ref().map(|v| v.value().clone()))
            .optional(
                "permission",
                &row.permission.as_ref().map(|v| v.value().clone()),
            )
            .field("revision", &(row.autonomy_revision as f64))
            .finish(),
    ))
}

fn deep_intent(text: &str) -> bool {
    if text.len() > 256 {
        return false;
    }
    let text = text
        .trim()
        .trim_end_matches(['.', '!', '?'])
        .to_ascii_lowercase();
    let text = text.strip_prefix("please ").unwrap_or(&text);
    let Some((verb, target)) = text.split_once(' ') else {
        return false;
    };
    if !matches!(
        verb,
        "read" | "search" | "review" | "research" | "inspect" | "retrieve"
    ) {
        return false;
    }
    let target = target
        .strip_prefix("the ")
        .or_else(|| target.strip_prefix("this "))
        .unwrap_or(target);
    matches!(
        target,
        "full session history"
            | "entire session history"
            | "complete session history"
            | "full conversation history"
            | "entire conversation history"
            | "full transcript"
            | "entire transcript"
            | "complete transcript"
            | "full history of this session"
            | "entire history of this session"
    )
}

pub(super) fn indexed(
    snapshot: &Snapshot,
    id: &session::Id,
    kind: &str,
    limit: usize,
) -> Result<Vec<ycoding_store::IndexCursor>, Error> {
    let prefix = tuple_key(&[
        KeyPart::String(id.as_lossless()),
        KeyPart::String(&kind.into()),
    ]);
    snapshot.index_cursors::<MessageTable>(
        "session_message_session_type_seq_idx",
        IndexQuery {
            lower: Bound::Unbounded,
            upper: Bound::Unbounded,
            prefix: Some(&prefix),
            order: IndexOrder::Descending,
            after: None,
            limit,
        },
    )
}

impl Scope {
    fn read(snapshot: &Snapshot, context: &Context, spend: Option<Spend>) -> Result<Self, Error> {
        check(&context.cancellation)?;
        let id = &context.session_id;
        let row = snapshot_session(snapshot, id)?;
        if row.time_removed.is_some() {
            return Err(unavailable());
        }
        let assistant = context.assistant().ok_or_else(unavailable)?;
        let cursor = indexed(snapshot, id, "assistant", 1)?
            .pop()
            .filter(|cursor| cursor.primary_key == key(assistant.message_id.as_lossless()))
            .ok_or_else(unavailable)?;
        let step = transcript::sequence(&cursor.logical_key).ok_or_else(unavailable)?;
        let mut end = step;
        if let Some(revert) = &row.revert {
            end = end.min(message_sequence(
                snapshot,
                id,
                &revert.domain()?.message_id,
            )?);
        }
        let mut request = 0;
        let mut research = false;
        let mut input = None;
        let mut isolated = spend.is_none()
            && !context.history.managed()
            && matches!(context.attribution, Attribution::Unset);
        for cursor in indexed(snapshot, id, "user", 32)? {
            let seq = transcript::sequence(&cursor.logical_key).ok_or_else(changed)?;
            if seq >= step {
                return Err(changed());
            }
            let Some(receipt) = snapshot.get::<AdmissionReceiptTable>(&cursor.primary_key)? else {
                continue;
            };
            if &receipt.session_id != id.as_lossless()
                || receipt.type_.as_str() != Some("user")
                || receipt.admitted_seq >= seq
            {
                return Err(changed());
            }
            isolated = false;
            if receipt.caused_by.is_some()
                || receipt
                    .input_origin
                    .as_ref()
                    .is_some_and(|origin| origin.as_str() != Some("direct"))
            {
                continue;
            }
            request = seq;
            if receipt
                .input_origin
                .as_ref()
                .and_then(LosslessString::as_str)
                == Some("direct")
                && seq < end
                && let Some(message) = snapshot.get::<MessageTable>(&cursor.primary_key)?
                && let session_message::Info::User(user) = message.into_info()?
                && input_origin(user.metadata.as_ref()) == Some("direct")
                && !user.metadata.as_ref().is_some_and(|fields| {
                    ["sharedContext", "expandedCommand", "coordination"]
                        .iter()
                        .any(|key| fields.get(&(*key).into()).is_some())
                })
            {
                if let Some(anchor) = context.attribution.anchor()
                    && anchor.session_id == *id
                    && anchor.input_id.as_lossless() == &receipt.id
                    && row.scope.as_str() == Some("bound")
                    && row.time_archived.is_none()
                    && row
                        .agent
                        .as_ref()
                        .is_none_or(|agent| agent == &context.agent)
                {
                    input = Some(anchor.input_id.clone());
                }
                if user.text.as_str().is_some_and(deep_intent) {
                    research = receipt
                        .text_digest
                        .as_ref()
                        .and_then(LosslessString::as_str)
                        == Some(&sha256(&canonical_json(&JsonValue::String(user.text))));
                }
            }
            break;
        }
        Ok(Self {
            id: id.clone(),
            assistant: assistant.message_id.clone(),
            step,
            request,
            research,
            input,
            framing: 128 + stringify_json(&JsonValue::String(assistant.call_id.clone())).len(),
            local: isolated.then(|| context.history.local.clone()),
            output_bytes: context.history.output_bytes(),
            visibility: visibility(&row),
            agent: context.agent.clone(),
            end,
        })
    }

    pub(super) fn visible(&self, row: &Session) -> bool {
        row.time_removed.is_none() && self.visibility == visibility(row)
    }

    fn limit(&self, envelope: usize) -> Limit {
        Limit {
            envelope,
            compact: self.output_bytes,
        }
    }

    pub(super) fn same_request(&self, other: &Self) -> bool {
        self.id == other.id
            && self.request == other.request
            && self.input == other.input
            && self.research == other.research
            && self.visibility == other.visibility
            && self.agent == other.agent
    }

    pub(super) fn carries(&self, other: &Self) -> bool {
        self.same_request(other)
            && self.step <= other.step
            && self.end <= other.end
            && self.output_bytes == other.output_bytes
            && match (&self.local, &other.local) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }

    pub(super) fn same(&self, other: &Self) -> bool {
        self.carries(other)
            && self.step == other.step
            && self.assistant == other.assistant
            && self.end == other.end
    }

    #[cfg(test)]
    pub(super) fn for_test(
        id: session::Id,
        assistant: session_message::Id,
        step: i64,
        request: i64,
        research: bool,
    ) -> Self {
        Self {
            id,
            assistant,
            step,
            request,
            research,
            framing: 140,
            local: None,
            output_bytes: PAGE_BYTES,
            input: None,
            visibility: String::new(),
            agent: "test".into(),
            end: step,
        }
    }
}

pub(super) enum Query {
    Search(Needle, Option<String>),
    At(session_message::Id, u64),
}

struct ScanBudget {
    limit: Limit,
    charged: Spend,
    limits: BudgetConstraints,
}

impl Query {
    fn prepare(input: Earlier) -> Result<(Self, String), Failure> {
        Ok(match input {
            Earlier::Search(text, before) => {
                let needle = Needle::for_model(&text)
                    .ok_or_else(|| Failure::message("Supply a nonempty history phrase"))?;
                let key = Self::search_key(&needle, before.as_deref());
                (Self::Search(needle, before), key)
            }
            Earlier::At(message, offset) => {
                let key = Self::detail_key(&message, offset);
                (Self::At(message, offset), key)
            }
        })
    }

    fn search_key(needle: &Needle, before: Option<&str>) -> String {
        sha256(&stringify_json(
            &ObjectEncoder::new()
                .field("search", needle.normalized().as_str())
                .optional("before", &before.map(LosslessString::from))
                .finish(),
        ))
    }

    fn detail_key(message: &session_message::Id, offset: u64) -> String {
        sha256(&stringify_json(
            &ObjectEncoder::new()
                .field("messageID", message)
                .field("offset", &(offset as f64))
                .finish(),
        ))
    }

    pub(super) fn continuation(&self, answer: &Answer) -> Option<String> {
        if let Some((message, offset)) = answer.next_range() {
            return Some(Self::detail_key(message, offset));
        }
        if let Self::Search(needle, before) = self
            && answer.next() == Next::ContinueSearch
            && let Some(cursor) = answer.before.as_ref().and_then(LosslessString::as_str)
            && before.as_deref() != Some(cursor)
        {
            return Some(Self::search_key(needle, Some(cursor)));
        }
        None
    }

    fn scan(
        &self,
        snapshot: &Snapshot,
        scope: &Scope,
        source: &Source,
        caller: &Context,
        budget: ScanBudget,
    ) -> Result<(Answer, JsonValue), Error> {
        let id = &scope.id;
        let valid = || {
            check(&caller.cancellation)?;
            source.valid().then_some(()).ok_or_else(changed)
        };
        valid()?;
        let missing_continuation =
            budget
                .charged
                .continuation_with(scope, Next::MissingRange, budget.limits);
        let answer = match self {
            Self::At(message, offset) => {
                let _turn = transcript::decoding_turn(i64::MAX);
                let info = earlier_message(snapshot, id, message, scope.end)?;
                return excerpt::fit(
                    id,
                    source.covered(message, &caller.history),
                    &info,
                    *offset,
                    None,
                    budget.limit,
                    missing_continuation,
                );
            }
            Self::Search(needle, before) => {
                let end = match before {
                    Some(before) => scope.end.min(edge(snapshot, id, before)?),
                    None => scope.end,
                };
                match transcript::search_checked(snapshot, id, needle, Place::Before(end), valid)? {
                    transcript::Search::Match(_, info, span) => {
                        return excerpt::fit(
                            id,
                            source.covered(info.id(), &caller.history),
                            &info,
                            0,
                            Some(span),
                            budget.limit,
                            missing_continuation,
                        );
                    }
                    transcript::Search::Unfinished(seq) => {
                        let mut answer = Answer::unfinished(id, seq);
                        answer.continuation = budget.charged.continuation_with(
                            scope,
                            Next::ContinueSearch,
                            budget.limits,
                        );
                        answer
                    }
                    transcript::Search::Exhausted => Answer::default(),
                }
            }
        };
        let value = answer.value(id, false, None);
        Ok((answer, value))
    }
}

impl Service {
    pub(crate) async fn model_lookup(
        &self,
        context: &Context,
        policy: &LeafPolicy,
        input: Earlier,
    ) -> Result<JsonValue, Failure> {
        let (query, fingerprint) = Query::prepare(input)?;
        let search = matches!(query, Query::Search(..));
        let turn = self
            .pipeline
            .transcript_cache()
            .evidence
            .turn(context.session_id.as_lossless());
        let _guard = futures_util::select_biased! {
            _ = context.cancellation.cancelled().fuse() => return Err(Failure::Cancelled),
            guard = turn.lock().fuse() => guard,
        };
        current(context, policy).await?;
        let pipeline = self.pipeline.clone();
        let caller = context.clone();
        let (scope, source, spent) = self
            .pipeline
            .read_transcript(move |snapshot| {
                let spent = Spend::load(&snapshot, caller.session_id.as_lossless())?;
                let scope = Scope::read(&snapshot, &caller, spent)?;
                let source = pipeline
                    .transcript_cache()
                    .evidence
                    .source(&snapshot, scope.clone());
                Ok((scope, source, spent))
            })
            .await
            .map_err(failure)?;
        let id = &context.session_id;
        let (lookup, prepared) = source.plan(&query, &fingerprint, &context.history);
        let (decision, value, limit, answer, mut next) = if let Some(answer) = prepared {
            (
                Decision::Reuse,
                answer.value(id, true, None),
                if search { SEARCH_BYTES } else { PAGE_BYTES },
                None,
                match answer.next() {
                    Next::MissingRange | Next::UseEvidence => Next::UseEvidence,
                    _ => Next::Stop,
                },
            )
        } else {
            let exhausted = spent
                .map(|spend| spend.exhausted(&scope, lookup, &context.history))
                .transpose()
                .map_err(failure)?
                .unwrap_or(false);
            let claim = if exhausted {
                Claim::Stop(false)
            } else {
                context
                    .history
                    .reserve(&self.client, &scope, &source, lookup, &context.cancellation)
                    .await
                    .map_err(failure)?
            };
            match claim {
                Claim::Stop(explain) => (
                    Decision::Stop,
                    excerpt::stop(id, explain),
                    SEARCH_BYTES,
                    None,
                    Next::Stop,
                ),
                Claim::Read(limit, charged) => {
                    source.consume(&fingerprint);
                    let caller = context.clone();
                    let expected = scope.clone();
                    let guard = source.clone();
                    let limits = BudgetConstraints::capture(context.history.room());
                    let (query, answer, value) = self
                        .pipeline
                        .read_transcript(move |snapshot| {
                            if !expected.same(&Scope::read(&snapshot, &caller, spent)?) {
                                return Err(changed());
                            }
                            let (answer, value) = query.scan(
                                &snapshot,
                                &expected,
                                &guard,
                                &caller,
                                ScanBudget {
                                    limit: expected.limit(limit),
                                    charged,
                                    limits,
                                },
                            )?;
                            Ok((query, answer, value))
                        })
                        .await
                        .map_err(failure)?;
                    let next = charged.guidance_with(&scope, answer.next(), limits);
                    (lookup.decision(), value, limit, Some((query, answer)), next)
                }
            }
        };
        let encoded = scope.limit(limit).measure(&value).map_err(failure)?;
        current(context, policy).await?;
        let caller = context.clone();
        let pipeline = self.pipeline.clone();
        let latest = self
            .pipeline
            .read_transcript(move |snapshot| {
                let latest = Scope::read(&snapshot, &caller, spent)?;
                if !pipeline.transcript_cache().evidence.observed(&snapshot) {
                    return Err(changed());
                }
                Ok(latest)
            })
            .await
            .map_err(failure)?;
        if !scope.same(&latest) || !source.valid() {
            return Err(failure(changed()));
        }
        check(&context.cancellation).map_err(failure)?;
        let receipt = answer.and_then(|(query, answer)| {
            source.insert(&query, fingerprint, answer, &context.history)
        });
        if receipt.is_none() && matches!(next, Next::MissingRange | Next::ContinueSearch) {
            next = Next::Stop;
        }
        context
            .history
            .returned(&source, decision, next, receipt, &value, encoded);
        Ok(value)
    }
}
