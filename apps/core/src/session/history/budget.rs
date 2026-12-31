use super::{PAGE_BYTES, SEARCH_BYTES, key, model::Scope, progress::Delivery};
use crate::{resources::tool_output_store::Limits, tools::code_mode::Cancellation};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, atomic::Ordering};
use ycoding_schema::{JsonValue, LosslessString, parse_json, stringify_json};
use ycoding_store::{
    Client, Error, Snapshot,
    resources::{self, KvTable},
    session::{self, DiagnosticMessageTable, Document, SessionTable},
};

const RESEARCH_PAGES: usize = 64;
const AUTOMATIC_BYTES: usize = PAGE_BYTES - 1024;
const MIN_RESPONSE: usize = 512;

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
        search: bool,
        cancel: &Cancellation,
    ) -> Result<Claim, Error> {
        let room = self.room.unwrap_or(usize::MAX);
        if let Some(local) = &scope.local {
            let mut spend = local.lock().unwrap_or_else(|e| e.into_inner());
            return spend.claim(scope, search, room);
        }
        let scope = scope.clone();
        let cancel = cancel.clone();
        client
            .submit(move |tx| {
                super::model::check(&cancel)?;
                let owner = scope.id.as_lossless();
                let row = tx
                    .get::<SessionTable>(&key(owner))?
                    .ok_or_else(super::unavailable)?;
                if session::deleted(tx, owner)?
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
                let claim = spend.claim(&scope, search, room)?;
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
    Read(usize),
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
        search: bool,
        access: &Access,
    ) -> Result<bool, Error> {
        Ok(matches!(
            self.claim(scope, search, access.room.unwrap_or(usize::MAX))?,
            Claim::Stop(false)
        ))
    }

    fn claim(&mut self, scope: &Scope, search: bool, room: usize) -> Result<Claim, Error> {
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
        let (limit, bytes) = if scope.research {
            (RESEARCH_PAGES, RESEARCH_PAGES * PAGE_BYTES)
        } else {
            (2, AUTOMATIC_BYTES)
        };
        let page = if search {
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
        if self.reads >= limit || available < MIN_RESPONSE {
            return Ok(Claim::Stop(!std::mem::replace(&mut self.explained, true)));
        }
        self.reads += 1;
        self.bytes += available;
        self.step_bytes += available + scope.framing;
        Ok(Claim::Read(available))
    }
}

pub(in crate::session) fn budget_key(session: &LosslessString) -> LosslessString {
    format!(
        "history-spend:{}",
        stringify_json(&JsonValue::String(session.clone()))
    )
    .into()
}
