use super::{
    Decision, Next, PAGE_BYTES, SEARCH_BYTES, evidence::Source, key, model::Scope,
    progress::Delivery,
};
use crate::{
    exec::{
        self,
        governor::{Governor, PressureBand, STARVATION_FLOOR_IDLE},
    },
    resources::tool_output_store::Limits,
    tools::code_mode::Cancellation,
};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, atomic::Ordering};
use ycoding_schema::{JsonValue, LosslessString, parse_json, stringify_json};
use ycoding_store::{
    Client, Error, Snapshot,
    resources::{self, KvTable},
    session::{self, DiagnosticMessageTable, Document, SessionTable},
};

const RESEARCH_PAGES: usize = 64;
const ORDINARY: usize = 2;
const MAX_AUTOMATIC: usize = 4;
const AUTOMATIC_BYTES: usize = PAGE_BYTES - 1024;
const MIN_RESPONSE: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Lookup {
    Search,
    Detail,
    OlderPage,
    MissingRange,
}

impl Lookup {
    pub(super) fn decision(self) -> Decision {
        match self {
            Self::Search => Decision::Search,
            Self::Detail => Decision::Detail,
            Self::OlderPage => Decision::ContinueSearch,
            Self::MissingRange => Decision::MissingRange,
        }
    }

    fn broad(self) -> bool {
        matches!(self, Self::Search | Self::OlderPage)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Continuation {
    Exhausted,
    Paused,
}

impl Continuation {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Exhausted => "exhausted",
            Self::Paused => "paused",
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Constraints {
    room: usize,
    pressure: PressureBand,
    read_stalled: bool,
    blocking_stalled: bool,
}

impl Constraints {
    pub(super) fn capture(room: usize) -> Self {
        Self {
            room,
            pressure: Governor::global().current().pressure,
            read_stalled: exec::read_blocking_pool_stalled(STARVATION_FLOOR_IDLE),
            blocking_stalled: exec::blocking_pool_stalled(STARVATION_FLOOR_IDLE),
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct Access {
    room: Option<usize>,
    output: Option<Limits>,
    pub(super) local: Arc<Mutex<Spend>>,
    pub(super) delivery: Option<Arc<Delivery>>,
}

impl Access {
    pub(crate) fn for_step(tokens: usize) -> Self {
        Self {
            room: Some(tokens.saturating_mul(4)),
            ..Default::default()
        }
    }

    pub(super) fn managed(&self) -> bool {
        self.room.is_some()
    }

    pub(super) fn room(&self) -> usize {
        self.room.unwrap_or(usize::MAX)
    }

    pub(crate) fn set_output(&mut self, limits: Limits) {
        self.output = Some(limits);
        self.delivery = Some(Arc::default());
    }

    pub(super) fn output_bytes(&self) -> usize {
        self.output
            .map_or(PAGE_BYTES, |limits| limits.max_bytes.min(PAGE_BYTES))
    }

    pub(crate) fn fits_output(&self, text: &LosslessString) -> bool {
        self.output.is_none_or(|limits| {
            text.as_str().is_some_and(|text| {
                text.len() <= limits.max_bytes && text.split('\n').count() <= limits.max_lines
            })
        })
    }

    pub(crate) fn start_program(&mut self) {
        self.delivery.get_or_insert_with(Arc::default);
    }

    pub(crate) fn program_limit(&self, verbatim: impl FnOnce() -> bool) -> Option<usize> {
        let bytes = self.delivery.as_ref()?.allowance.load(Ordering::Acquire);
        if bytes == 0 {
            return None;
        }
        Some(if verbatim() {
            PAGE_BYTES
        } else {
            bytes.clamp(MIN_RESPONSE, PAGE_BYTES)
        })
    }

    pub(super) async fn reserve(
        &self,
        client: &Client,
        scope: &Scope,
        source: &Arc<Source>,
        lookup: Lookup,
        cancel: &Cancellation,
    ) -> Result<Claim, Error> {
        let room = self.room.unwrap_or(usize::MAX);
        if let Some(local) = &scope.local {
            let mut spend = local.lock().unwrap_or_else(|e| e.into_inner());
            super::model::check(cancel)?;
            if !source.valid() {
                return Err(super::model::changed());
            }
            return spend.claim(scope, lookup, room);
        }
        let source = source.clone();
        let scope = scope.clone();
        let cancel = cancel.clone();
        client
            .submit(move |tx| {
                super::model::check(&cancel)?;
                let owner = scope.id.as_lossless();
                let row = tx
                    .get::<SessionTable>(&key(owner))?
                    .ok_or_else(super::unavailable)?;
                if !source.valid()
                    || session::deleted(tx, owner)?
                    || !scope.visible(&row)
                    || !tx
                        .get::<DiagnosticMessageTable>(&key(scope.assistant.as_lossless()))?
                        .is_some_and(|message| {
                            &message.session_id == owner && message.seq == scope.step
                        })
                {
                    return Err(super::model::changed());
                }
                let name = budget_key(owner);
                let mut spend = tx
                    .get::<KvTable>(&key(&name))?
                    .map(|kv| Spend::decode(kv.value.value()))
                    .transpose()?
                    .unwrap_or_default();
                let before = spend;
                let claim = spend.claim(&scope, lookup, room)?;
                if before != spend {
                    super::model::check(&cancel)?;
                    let encoded = serde_json::to_string(&spend)
                        .map_err(|_| Error::Rejected("Invalid history spend"))?;
                    let value = parse_json(&encoded)
                        .map_err(|_| Error::Rejected("Invalid history spend"))?;
                    resources::set_kv(tx, &name, &Document::new(value)?, row.time_updated)?;
                }
                Ok(claim)
            })?
            .await
    }
}

pub(super) enum Claim {
    Read(usize, Spend),
    Stop(bool),
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Serialize)]
pub(super) struct Spend {
    request: i64,
    reads: usize,
    bytes: usize,
    step: i64,
    step_bytes: usize,
    explained: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    extra_search: Option<bool>,
}

impl Spend {
    pub(super) fn matches(&self, scope: &Scope, scans: u32) -> bool {
        self.request == scope.request && self.reads == scans as usize
    }

    fn decode(value: &JsonValue) -> Result<Self, Error> {
        serde_json::from_str(&stringify_json(value))
            .map_err(|_| Error::Incompatible("Invalid history spend"))
    }

    pub(super) fn load(snapshot: &Snapshot, id: &LosslessString) -> Result<Option<Self>, Error> {
        resources::get_kv(snapshot, &budget_key(id))?
            .map(|doc| Self::decode(doc.value()))
            .transpose()
    }

    pub(super) fn exhausted(
        mut self,
        scope: &Scope,
        lookup: Lookup,
        access: &Access,
    ) -> Result<bool, Error> {
        Ok(matches!(
            self.claim(scope, lookup, access.room.unwrap_or(usize::MAX))?,
            Claim::Stop(false)
        ))
    }

    fn allows_extra(&self, lookup: Lookup) -> bool {
        if self.reads >= MAX_AUTOMATIC {
            return false;
        }
        match lookup {
            Lookup::MissingRange => true,
            Lookup::OlderPage => self.reads == ORDINARY || self.extra_search == Some(false),
            Lookup::Search | Lookup::Detail => false,
        }
    }

    fn permits_extra(
        &self,
        scope: &Scope,
        lookup: Lookup,
        pressure: PressureBand,
        read_stalled: bool,
        blocking_stalled: bool,
    ) -> bool {
        self.allows_extra(lookup)
            && (scope.request != 0 || scope.local.is_some())
            && pressure == PressureBand::Normal
            && !read_stalled
            && !blocking_stalled
    }

    #[cfg(test)]
    pub(super) fn guidance(&self, scope: &Scope, next: Next) -> Next {
        self.guidance_with(scope, next, Constraints::capture(usize::MAX))
    }

    pub(super) fn continuation_with(
        &self,
        scope: &Scope,
        next: Next,
        limits: Constraints,
    ) -> Option<Continuation> {
        let follow = match next {
            Next::MissingRange => Lookup::MissingRange,
            Next::ContinueSearch => Lookup::OlderPage,
            _ => return None,
        };
        if scope.research {
            if self.reads >= RESEARCH_PAGES
                || (RESEARCH_PAGES * PAGE_BYTES).saturating_sub(self.bytes) < MIN_RESPONSE
            {
                return Some(Continuation::Exhausted);
            }
            return (limits
                .room
                .saturating_sub(self.step_bytes)
                .saturating_sub(scope.framing)
                < MIN_RESPONSE)
                .then_some(Continuation::Paused);
        }
        if AUTOMATIC_BYTES.saturating_sub(self.bytes) < MIN_RESPONSE
            || (self.reads >= ORDINARY
                && (!self.allows_extra(follow) || (scope.request == 0 && scope.local.is_none())))
        {
            return Some(Continuation::Exhausted);
        }
        if limits
            .room
            .saturating_sub(self.step_bytes)
            .saturating_sub(scope.framing)
            < MIN_RESPONSE
            || (self.reads >= ORDINARY
                && (limits.pressure != PressureBand::Normal
                    || limits.read_stalled
                    || limits.blocking_stalled))
        {
            return Some(Continuation::Paused);
        }
        None
    }

    pub(super) fn guidance_with(&self, scope: &Scope, next: Next, limits: Constraints) -> Next {
        if self.continuation_with(scope, next, limits).is_some() {
            Next::Stop
        } else {
            next
        }
    }

    fn claim(&mut self, scope: &Scope, lookup: Lookup, room: usize) -> Result<Claim, Error> {
        self.claim_with(
            scope,
            lookup,
            room,
            Governor::global().current().pressure,
            exec::read_blocking_pool_stalled(STARVATION_FLOOR_IDLE),
            exec::blocking_pool_stalled(STARVATION_FLOOR_IDLE),
        )
    }

    fn claim_with(
        &mut self,
        scope: &Scope,
        lookup: Lookup,
        room: usize,
        pressure: PressureBand,
        read_stalled: bool,
        blocking_stalled: bool,
    ) -> Result<Claim, Error> {
        if self.request > scope.request || self.step > scope.step {
            return Err(super::model::changed());
        }
        if self.request < scope.request {
            *self = Self {
                request: scope.request,
                ..Default::default()
            };
        }
        if self.step < scope.step {
            self.step = scope.step;
            self.step_bytes = 0;
        }
        let bytes = if scope.research {
            RESEARCH_PAGES * PAGE_BYTES
        } else {
            AUTOMATIC_BYTES
        };
        let page = if lookup.broad() {
            SEARCH_BYTES
        } else if !scope.research && self.reads == 0 {
            AUTOMATIC_BYTES / 2
        } else {
            PAGE_BYTES
        };
        let available = page.min(bytes.saturating_sub(self.bytes)).min(
            room.saturating_sub(self.step_bytes)
                .saturating_sub(scope.framing),
        );
        let extra = !scope.research && self.reads >= ORDINARY;
        if available < MIN_RESPONSE
            || self.reads >= RESEARCH_PAGES
            || (extra
                && !self.permits_extra(scope, lookup, pressure, read_stalled, blocking_stalled))
        {
            return Ok(Claim::Stop(!std::mem::replace(&mut self.explained, true)));
        }
        if extra {
            self.extra_search = Some(lookup.broad() || self.extra_search == Some(true));
        }
        self.reads += 1;
        self.bytes += available;
        self.step_bytes += available + scope.framing;
        Ok(Claim::Read(available, *self))
    }
}

pub(in crate::session) fn budget_key(session: &LosslessString) -> LosslessString {
    format!(
        "history-spend:{}",
        stringify_json(&JsonValue::String(session.clone()))
    )
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ycoding_schema::{session, session_message};

    #[test]
    #[ignore = "requires a private Session snapshot containing a completed long Markdown shell read"]
    fn four_real_shell_ranges_keep_source_offsets_and_stop_before_a_fifth_read() {
        use crate::session::history::excerpt::{Limit, fit};
        use ycoding_schema::DomainDecode;

        let path = std::env::var_os("YCODING_TEST_SHELL_HISTORY").unwrap();
        let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let id = ycoding_schema::session::Id::new(raw["session"].as_str().unwrap()).unwrap();
        let message =
            session_message::Info::decode(&parse_json(&raw["message"].to_string()).unwrap())
                .unwrap();
        let session_message::Info::Shell(shell) = &message else {
            panic!("expected a recorded shell command");
        };
        assert_eq!(shell.exit, Some(0.0));
        let mut spend = Spend::default();
        let mut covered = Vec::new();
        let mut offset = 0;
        let mut bytes = 0;
        for step in 1..=5 {
            let scope = Scope::for_test(id.clone(), message.id().clone(), step, 1, false);
            let limits = Constraints::capture(1800);
            let lookup = if step == 1 {
                Lookup::Detail
            } else {
                Lookup::MissingRange
            };
            let claim = spend.claim(&scope, lookup, limits.room).unwrap();
            if step == 5 {
                assert!(matches!(claim, Claim::Stop(true)));
                assert_eq!(spend.reads, 4);
                break;
            }
            let Claim::Read(envelope, charged) = claim else {
                panic!("missing permitted range {step}");
            };
            let limit = Limit {
                envelope,
                compact: PAGE_BYTES,
            };
            let (answer, value) = fit(
                &id,
                covered.clone(),
                &message,
                offset,
                None,
                limit,
                charged.continuation_with(&scope, Next::MissingRange, limits),
            )
            .unwrap();
            bytes += limit.measure(&value).unwrap();
            let page: serde_json::Value = serde_json::from_str(&stringify_json(&value)).unwrap();
            let range = answer.range(message.id()).unwrap();
            assert_eq!(range.start, offset);
            assert_eq!(page["next"].as_u64(), Some(range.end));
            assert_eq!(
                page["text"].as_str().unwrap().len() as u64,
                range.end - offset
            );
            assert_eq!(
                page["continuation"],
                if step == 4 { "exhausted" } else { "paused" }
            );
            assert!(page.get("stop").is_none());
            assert_eq!(
                charged.guidance_with(&scope, answer.next(), limits),
                Next::Stop
            );
            offset = range.end;
            covered.push(range);
        }
        assert!(bytes <= AUTOMATIC_BYTES);
        eprintln!(
            "delivered={bytes} text={offset} scans={} attempts=5",
            spend.reads
        );
    }

    fn scope(request: i64, research: bool) -> Scope {
        Scope::for_test(
            session::Id::new("ses_budget_test").unwrap(),
            session_message::Id::new("msg_step").unwrap(),
            10,
            request,
            research,
        )
    }

    #[test]
    fn legacy_spend_record_without_extra_search_decodes_and_denies_extra_broad_scan() {
        let value = parse_json(
            r#"{"request":1,"reads":3,"bytes":4096,"step":10,"step_bytes":0,"explained":false}"#,
        )
        .unwrap();
        let mut spend = Spend::decode(&value).unwrap();
        assert_eq!(spend.extra_search, None);
        assert!(!spend.allows_extra(Lookup::OlderPage));
        assert!(spend.allows_extra(Lookup::MissingRange));
        let s = scope(1, false);
        assert_eq!(spend.guidance(&s, Next::ContinueSearch), Next::Stop);
        assert_eq!(spend.guidance(&s, Next::MissingRange), Next::MissingRange);
        assert!(matches!(
            spend.claim(&s, Lookup::OlderPage, usize::MAX).unwrap(),
            Claim::Stop(true)
        ));
    }

    #[test]
    fn guidance_matches_claim_when_request_id_is_absent_and_cannot_authorize_extra_work() {
        let s = scope(0, false);
        let mut spend = Spend {
            request: 0,
            reads: ORDINARY,
            bytes: 4096,
            step: 10,
            step_bytes: 0,
            explained: false,
            extra_search: None,
        };
        assert!(matches!(
            spend.claim(&s, Lookup::MissingRange, usize::MAX).unwrap(),
            Claim::Stop(true)
        ));
        spend.explained = false;
        assert_eq!(
            spend.guidance(&s, Next::MissingRange),
            Next::Stop,
            "guidance must agree with claim when request == 0 blocks optional extra reads"
        );
        assert_eq!(
            spend.guidance(&s, Next::ContinueSearch),
            Next::Stop,
            "guidance must agree with claim when request == 0 blocks optional extra searches"
        );
    }

    #[test]
    fn pressure_and_blocking_pool_stalls_decline_optional_extra_reads_and_match_guidance() {
        let s = scope(1, false);
        for (pressure, read_stalled, blocking_stalled) in [
            (PressureBand::Elevated, false, false),
            (PressureBand::High, false, false),
            (PressureBand::Critical, false, false),
            (PressureBand::Normal, true, false),
            (PressureBand::Normal, false, true),
        ] {
            // Normal reads (1 and 2) are unaffected by optional-work pressure checks.
            let mut normal = Spend {
                request: 1,
                reads: 1,
                bytes: SEARCH_BYTES,
                step: 10,
                step_bytes: 0,
                explained: false,
                extra_search: None,
            };
            assert!(matches!(
                normal
                    .claim_with(
                        &s,
                        Lookup::OlderPage,
                        usize::MAX,
                        pressure,
                        read_stalled,
                        blocking_stalled
                    )
                    .unwrap(),
                Claim::Read(SEARCH_BYTES, _)
            ));
            // Optional reads (3 and 4) stop in both guidance and claim.
            for (lookup, next) in [
                (Lookup::MissingRange, Next::MissingRange),
                (Lookup::OlderPage, Next::ContinueSearch),
            ] {
                let mut spend = Spend {
                    request: 1,
                    reads: ORDINARY,
                    bytes: SEARCH_BYTES * 2,
                    step: 10,
                    step_bytes: 0,
                    explained: false,
                    extra_search: None,
                };
                assert_eq!(
                    spend.continuation_with(
                        &s,
                        next,
                        Constraints {
                            room: usize::MAX,
                            pressure,
                            read_stalled,
                            blocking_stalled,
                        },
                    ),
                    Some(Continuation::Paused)
                );
                assert_eq!(
                    spend.guidance_with(
                        &s,
                        next,
                        Constraints {
                            room: usize::MAX,
                            pressure,
                            read_stalled,
                            blocking_stalled,
                        },
                    ),
                    Next::Stop
                );
                assert!(matches!(
                    spend
                        .claim_with(
                            &s,
                            lookup,
                            usize::MAX,
                            pressure,
                            read_stalled,
                            blocking_stalled
                        )
                        .unwrap(),
                    Claim::Stop(true)
                ));
                assert!(matches!(
                    spend
                        .claim_with(
                            &s,
                            lookup,
                            usize::MAX,
                            pressure,
                            read_stalled,
                            blocking_stalled
                        )
                        .unwrap(),
                    Claim::Stop(false)
                ));
                assert_eq!(spend.reads, ORDINARY);
                assert_eq!(spend.extra_search, None);
            }
        }
        // Returning to normal pressure with unconsumed slot still admits the 3rd lookup.
        let mut recovered = Spend {
            request: 1,
            reads: ORDINARY,
            bytes: SEARCH_BYTES * 2,
            step: 10,
            step_bytes: 0,
            explained: true,
            extra_search: None,
        };
        assert_eq!(
            recovered.guidance_with(
                &s,
                Next::MissingRange,
                Constraints {
                    room: usize::MAX,
                    pressure: PressureBand::Normal,
                    read_stalled: false,
                    blocking_stalled: false,
                },
            ),
            Next::MissingRange
        );
        assert!(matches!(
            recovered
                .claim_with(
                    &s,
                    Lookup::MissingRange,
                    usize::MAX,
                    PressureBand::Normal,
                    false,
                    false
                )
                .unwrap(),
            Claim::Read(_, _)
        ));
    }

    #[test]
    fn low_step_headroom_declines_qualifying_third_without_consuming_it_for_the_next_step() {
        let step1 = scope(1, false);
        let step2 = Scope::for_test(
            session::Id::new("ses_budget_test").unwrap(),
            session_message::Id::new("msg_step").unwrap(),
            11,
            1,
            false,
        );
        let mut spend = Spend::default();
        // Framing is 140 bytes: two 2048-byte searches cost (2048 + 140) * 2 = 4376 bytes.
        // 1256 tokens = 5024 bytes -> 5024 - 4376 - 140 = 508 < 512 (MIN_RESPONSE).
        let tight = Access::for_step(1256).room.unwrap();
        assert!(matches!(
            spend.claim(&step1, Lookup::Search, tight).unwrap(),
            Claim::Read(SEARCH_BYTES, _)
        ));
        assert!(matches!(
            spend.claim(&step1, Lookup::OlderPage, tight).unwrap(),
            Claim::Read(SEARCH_BYTES, _)
        ));
        assert!(matches!(
            spend.claim(&step1, Lookup::MissingRange, tight).unwrap(),
            Claim::Stop(true)
        ));
        assert_eq!(
            (spend.reads, spend.bytes, spend.extra_search),
            (ORDINARY, SEARCH_BYTES * 2, None)
        );
        // Step 2 resets step_bytes; the unconsumed continuation now succeeds.
        let wide = Access::for_step(4096).room.unwrap();
        assert!(matches!(
            spend.claim(&step2, Lookup::MissingRange, wide).unwrap(),
            Claim::Read(3072, charged) if charged.reads == 3 && charged.extra_search == Some(false)
        ));
        // Exact 512-byte boundary succeeds in the same Step: 4376 + 140 + 512 = 5028 = 1257 * 4.
        let mut boundary = Spend::default();
        let exact = Access::for_step(1257).room.unwrap();
        assert!(matches!(
            boundary.claim(&step1, Lookup::Search, exact).unwrap(),
            Claim::Read(SEARCH_BYTES, _)
        ));
        assert!(matches!(
            boundary.claim(&step1, Lookup::OlderPage, exact).unwrap(),
            Claim::Read(SEARCH_BYTES, _)
        ));
        assert!(matches!(
            boundary.claim(&step1, Lookup::MissingRange, exact).unwrap(),
            Claim::Read(MIN_RESPONSE, charged) if charged.reads == 3 && charged.extra_search == Some(false)
        ));
        // 4th lookup can take the one allowed extra broad scan; 5th is denied.
        assert!(matches!(
            boundary
                .claim(&step2, Lookup::OlderPage, wide)
                .unwrap(),
            Claim::Read(SEARCH_BYTES, charged) if charged.reads == 4 && charged.extra_search == Some(true)
        ));
        assert!(matches!(
            boundary.claim(&step2, Lookup::MissingRange, wide).unwrap(),
            Claim::Stop(true)
        ));
    }

    #[test]
    fn continuation_distinguishes_available_paused_and_exhausted_states() {
        let normal = |room| Constraints {
            room,
            pressure: PressureBand::Normal,
            read_stalled: false,
            blocking_stalled: false,
        };
        let s = scope(1, false);

        // Non-continuable outcomes never report exhausted or paused.
        let max_spent = Spend {
            request: 1,
            reads: MAX_AUTOMATIC,
            bytes: AUTOMATIC_BYTES,
            step: 10,
            step_bytes: 0,
            explained: false,
            extra_search: Some(true),
        };
        assert_eq!(
            max_spent.continuation_with(&s, Next::UseEvidence, normal(usize::MAX)),
            None
        );
        assert_eq!(
            max_spent.continuation_with(&s, Next::Stop, normal(usize::MAX)),
            None
        );
        // Terminal exhaustion: max automatic reads reached, or byte budget depleted.
        assert_eq!(
            max_spent.continuation_with(&s, Next::MissingRange, normal(usize::MAX)),
            Some(Continuation::Exhausted)
        );
        let byte_spent = Spend {
            request: 1,
            reads: ORDINARY,
            bytes: AUTOMATIC_BYTES - MIN_RESPONSE + 1,
            step: 10,
            step_bytes: 0,
            explained: false,
            extra_search: None,
        };
        assert_eq!(
            byte_spent.continuation_with(&s, Next::MissingRange, normal(usize::MAX)),
            Some(Continuation::Exhausted)
        );
        // Terminal exhaustion: extra broad search already used at read 3, but missing range remains open.
        let extra_search_spent = Spend {
            request: 1,
            reads: 3,
            bytes: SEARCH_BYTES * 3,
            step: 10,
            step_bytes: 0,
            explained: false,
            extra_search: Some(true),
        };
        assert_eq!(
            extra_search_spent.continuation_with(&s, Next::ContinueSearch, normal(usize::MAX)),
            Some(Continuation::Exhausted)
        );
        assert_eq!(
            extra_search_spent.continuation_with(&s, Next::MissingRange, normal(usize::MAX)),
            None
        );
        // Terminal exhaustion: no request ID at ordinary limit.
        let no_req_scope = scope(0, false);
        let at_ordinary = Spend {
            request: 0,
            reads: ORDINARY,
            bytes: SEARCH_BYTES * 2,
            step: 10,
            step_bytes: 0,
            explained: false,
            extra_search: None,
        };
        assert_eq!(
            at_ordinary.continuation_with(&no_req_scope, Next::MissingRange, normal(usize::MAX)),
            Some(Continuation::Exhausted)
        );
        // Temporary pause: low per-step headroom while request budget remains.
        let tight = Access::for_step(1256).room.unwrap();
        let step_full = Spend {
            request: 1,
            reads: ORDINARY,
            bytes: SEARCH_BYTES * 2,
            step: 10,
            step_bytes: (SEARCH_BYTES + 140) * 2,
            explained: false,
            extra_search: None,
        };
        assert_eq!(
            step_full.continuation_with(&s, Next::MissingRange, normal(tight)),
            Some(Continuation::Paused)
        );
        assert_eq!(
            step_full.guidance_with(&s, Next::MissingRange, normal(tight)),
            Next::Stop
        );
        assert_eq!(
            step_full.continuation_with(&s, Next::MissingRange, normal(usize::MAX)),
            None
        );
        // Research mode: exhausted at RESEARCH_PAGES, paused when step room < MIN_RESPONSE.
        let r = scope(1, true);
        let research_full = Spend {
            request: 1,
            reads: RESEARCH_PAGES,
            bytes: RESEARCH_PAGES * PAGE_BYTES,
            step: 10,
            step_bytes: 0,
            explained: false,
            extra_search: None,
        };
        assert_eq!(
            research_full.continuation_with(&r, Next::MissingRange, normal(usize::MAX)),
            Some(Continuation::Exhausted)
        );
        let research_open = Spend {
            request: 1,
            reads: 1,
            bytes: PAGE_BYTES,
            step: 10,
            step_bytes: 0,
            explained: false,
            extra_search: None,
        };
        assert_eq!(
            research_open.continuation_with(&r, Next::MissingRange, normal(100)),
            Some(Continuation::Paused)
        );
        assert_eq!(
            research_open.continuation_with(&r, Next::MissingRange, normal(usize::MAX)),
            None
        );
    }
}
