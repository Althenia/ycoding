use super::{code_mode::Cancellation, context::Context, materialization, registry::Failure};
use crate::session::{prompt_cache::sha256, store};
use futures_util::FutureExt;
use see::sync as watch;
use std::{
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
};
use ycoding_ai::llm::{ToolDefinition, ToolOutput};
use ycoding_schema::{
    DomainEncode, JsonPath, JsonValue, LosslessString, ObjectDecoder, ObjectEncoder, domain,
    llm::ToolContent, session, session_error, tool_invocation,
};
use ycoding_store::{resources::ExternalInvocation, session::Document};

pub use super::context::CurrentCheck;

#[derive(Clone)]
pub struct Principal {
    source: tool_invocation::ExternalSource,
    durable_key: LosslessString,
    grant: Option<crate::dots::native::direct::Grant>,
}

impl Principal {
    pub fn new(source: tool_invocation::ExternalSource, durable_key: [u8; 32]) -> Self {
        Self {
            source,
            durable_key: durable_key
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
                .into(),
            grant: None,
        }
    }

    pub fn admitted(
        source: tool_invocation::ExternalSource,
        durable_key: [u8; 32],
        grant: crate::dots::native::direct::Grant,
    ) -> Self {
        Self {
            grant: Some(grant),
            ..Self::new(source, durable_key)
        }
    }

    pub fn source(&self) -> &tool_invocation::ExternalSource {
        &self.source
    }

    pub fn admission(&self) -> Result<crate::dots::Admission, Failure> {
        self.grant
            .as_ref()
            .map(|grant| grant.admission().clone())
            .ok_or(Failure::Cancelled)
    }

    pub fn lifecycle(&self) -> Result<crate::dots::native::Lifecycle, Failure> {
        self.grant
            .as_ref()
            .map(|grant| grant.lifecycle().clone())
            .ok_or(Failure::Cancelled)
    }
}

pub struct Scope {
    pub target: session::Id,
    pub materialization: materialization::Materialization,
    pub context: Context,
}

pub struct CatalogScope {
    pub target: session::Id,
    pub materialization: materialization::Materialization,
    pub current: CurrentCheck,
}

pub type ExternalFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, Failure>> + Send + 'a>>;

pub trait Controls: Send + Sync {
    fn catalog(&self) -> Vec<ToolDefinition>;
    fn validate<'a>(
        &'a self,
        principal: &'a Principal,
        request: &'a Request,
        current: CurrentCheck,
        cancellation: Cancellation,
    ) -> ExternalFuture<'a, ()>;
    fn invoke<'a>(
        &'a self,
        principal: &'a Principal,
        request: &'a Request,
        current: CurrentCheck,
        cancellation: Cancellation,
    ) -> ExternalFuture<'a, Outcome>;
}

pub trait SessionResolver: Send + Sync {
    fn catalog<'a>(
        &'a self,
        target: &'a session::Id,
        current: CurrentCheck,
        cancellation: Cancellation,
    ) -> ExternalFuture<'a, CatalogScope>;
    fn resolve<'a>(
        &'a self,
        target: &'a session::Id,
        source: tool_invocation::Source,
        current: CurrentCheck,
        cancellation: Cancellation,
    ) -> ExternalFuture<'a, Scope>;
}

#[derive(Clone)]
pub struct Request {
    pub id: LosslessString,
    pub target: Option<session::Id>,
    pub name: LosslessString,
    pub input: JsonValue,
}

pub struct Catalog {
    pub tools: Vec<ToolDefinition>,
    pub revision: LosslessString,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Completed(ToolOutput),
    Failed(session_error::Error),
    Cancelled,
    OutcomeUnknown,
}

#[derive(Clone)]
pub struct Service {
    sessions: store::Service,
    controls: Arc<dyn Controls>,
    resolver: Arc<dyn SessionResolver>,
    inflight: Arc<Mutex<BTreeMap<LosslessString, Active>>>,
}

#[derive(Clone)]
struct Active {
    settled: watch::Sender<bool>,
    cancellation: Cancellation,
}

enum Prepared {
    Control,
    Tool(Box<Scope>),
}

impl Service {
    pub fn new(
        sessions: store::Service,
        controls: Arc<dyn Controls>,
        resolver: Arc<dyn SessionResolver>,
    ) -> Self {
        Self {
            sessions,
            controls,
            resolver,
            inflight: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    pub async fn catalog(
        &self,
        target: Option<&session::Id>,
        admission: Option<crate::dots::Admission>,
        current: CurrentCheck,
        cancellation: Cancellation,
    ) -> Result<Catalog, Error> {
        let current = match target {
            Some(target) => self.target_current(
                admission.ok_or(Error::Execution(Failure::Cancelled))?,
                target,
                current,
            ),
            None => current,
        };
        current().await.map_err(Error::Execution)?;
        if cancellation.is_cancelled() {
            return Err(Error::Execution(Failure::Cancelled));
        }
        let mut tools = self.controls.catalog();
        if let Some(target) = target {
            let scope = self
                .resolver
                .catalog(target, current.clone(), cancellation.clone())
                .await
                .map_err(Error::Execution)?;
            if scope.target != *target {
                return Err(Error::Target);
            }
            (scope.current)().await.map_err(Error::Execution)?;
            tools.extend(scope.materialization.definitions);
        }
        tools.sort_by(|left, right| left.name.cmp(&right.name));
        if tools.windows(2).any(|pair| pair[0].name == pair[1].name) {
            return Err(Error::Conflict);
        }
        let revision = sha256(&ycoding_schema::stringify_json(&JsonValue::Array(
            tools
                .iter()
                .map(|definition| {
                    ObjectEncoder::new()
                        .field("name", &definition.name)
                        .field("description", &definition.description)
                        .field("input", &definition.input_schema)
                        .optional("output", &definition.output_schema)
                        .finish()
                })
                .collect(),
        )))
        .into();
        current().await.map_err(Error::Execution)?;
        if cancellation.is_cancelled() {
            return Err(Error::Execution(Failure::Cancelled));
        }
        Ok(Catalog { tools, revision })
    }

    pub async fn invoke(
        &self,
        principal: &Principal,
        request: Request,
        current: CurrentCheck,
        cancellation: Cancellation,
    ) -> Result<Outcome, Error> {
        if request.id.is_empty()
            || request.id.len() > 256
            || request.name.is_empty()
            || request.name.len() > 256
        {
            return Err(Error::Request);
        }
        if principal.source.invocation_id != request.id {
            return Err(Error::Conflict);
        }
        let control_matches = self
            .controls
            .catalog()
            .into_iter()
            .filter(|definition| definition.name == request.name)
            .count();
        current().await.map_err(Error::Execution)?;
        let now = chrono::Utc::now().timestamp_millis();
        let row = self
            .sessions
            .admit_external_invocation(ExternalInvocation {
                id: principal.durable_key.clone(),
                source: document(
                    tool_invocation::Source::External(principal.source.clone()).encode(),
                )?,
                target_session_id: request
                    .target
                    .as_ref()
                    .map(|target| target.as_lossless().clone()),
                name: request.name.clone(),
                request_digest: sha256(&ycoding_schema::stringify_json(
                    &ObjectEncoder::new()
                        .optional(
                            "target",
                            &request
                                .target
                                .as_ref()
                                .map(|target| target.as_lossless().clone()),
                        )
                        .field("name", &request.name)
                        .field("input", &request.input)
                        .finish(),
                ))
                .into(),
                state: "admitted".into(),
                cancel_requested: 0,
                nested: document(JsonValue::Object(Default::default()))?,
                outcome: None,
                time_created: now,
                time_updated: now,
            })
            .await?;
        let current = if control_matches == 0 {
            match request.target.as_ref() {
                Some(target) => match principal.admission() {
                    Ok(admission) => self.target_current(admission, target, current),
                    Err(error) if row.state.as_str() == Some("admitted") => {
                        return self.settle(principal, failure(error)).await;
                    }
                    Err(error) => return Ok(failure(error)),
                },
                None => current,
            }
        } else {
            current
        };
        if let Err(error) = current().await {
            if row.state.as_str() == Some("admitted") {
                return self.settle(principal, failure(error)).await;
            }
            return Ok(failure(error));
        }
        if cancellation.is_cancelled() {
            return Err(Error::Execution(Failure::Cancelled));
        }
        match row.state.as_str() {
            Some("completed") => return decode_completed(&row),
            Some("failed") => return decode_failed(&row),
            Some("cancelled") => return Ok(Outcome::Cancelled),
            Some("outcome_unknown") => return Ok(Outcome::OutcomeUnknown),
            Some("admitted") => {}
            Some("dispatched") => {
                let receiver = self
                    .inflight
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .get(&principal.durable_key)
                    .map(|active| active.settled.subscribe());
                let Some(mut receiver) = receiver else {
                    return self.settle(principal, Outcome::OutcomeUnknown).await;
                };
                wait_for_settlement(&mut receiver, &current, &cancellation).await?;
                return self.reconcile(&principal.durable_key);
            }
            _ => return Err(Error::Record),
        }
        let (settled, _) = watch::channel(false);
        let joined = {
            let mut inflight = self
                .inflight
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if let Some(active) = inflight.get(&principal.durable_key) {
                Some(active.settled.subscribe())
            } else {
                if inflight.len() >= 128 {
                    return Err(Error::Capacity);
                }
                inflight.insert(
                    principal.durable_key.clone(),
                    Active {
                        settled,
                        cancellation: cancellation.clone(),
                    },
                );
                None
            }
        };
        if let Some(mut receiver) = joined {
            wait_for_settlement(&mut receiver, &current, &cancellation).await?;
            return self.reconcile(&principal.durable_key);
        }
        let _inflight = Inflight {
            service: self,
            id: principal.durable_key.clone(),
        };
        if row.cancel_requested != 0 || cancellation.is_cancelled() {
            return self.settle(principal, Outcome::Cancelled).await;
        }
        let prepared = if control_matches > 1 {
            return self.settle(principal, conflict()).await;
        } else if control_matches == 1 {
            if let Err(error) = self
                .controls
                .validate(principal, &request, current.clone(), cancellation.clone())
                .await
            {
                return self.settle(principal, failure(error)).await;
            }
            Prepared::Control
        } else {
            let Some(target) = request.target.as_ref() else {
                return self.settle(principal, unknown_tool()).await;
            };
            let scope = match self
                .resolver
                .resolve(
                    target,
                    tool_invocation::Source::External(principal.source.clone()),
                    current.clone(),
                    cancellation.clone(),
                )
                .await
            {
                Ok(scope) => scope,
                Err(error) => return self.settle(principal, failure(error)).await,
            };
            if scope.target != *target || scope.context.session_id != *target {
                return self.settle(principal, conflict()).await;
            }
            let count = scope
                .materialization
                .definitions
                .iter()
                .filter(|definition| definition.name == request.name)
                .count();
            if count == 0 {
                return self.settle(principal, unknown_tool()).await;
            }
            if count > 1 {
                return self.settle(principal, conflict()).await;
            }
            Prepared::Tool(Box::new(scope))
        };
        if current().await.is_err() || cancellation.is_cancelled() {
            return self.settle(principal, Outcome::Cancelled).await;
        }
        let dispatched = match self
            .sessions
            .dispatch_external_invocation(
                principal.durable_key.clone(),
                chrono::Utc::now().timestamp_millis(),
            )
            .await
        {
            Ok(dispatched) => dispatched,
            Err(error) => {
                self.finish(&principal.durable_key);
                return Err(error.into());
            }
        };
        if !dispatched {
            let outcome = self.reconcile(&principal.durable_key)?;
            self.finish(&principal.durable_key);
            return Ok(outcome);
        }
        let outcome = match prepared {
            Prepared::Control => match self
                .controls
                .invoke(principal, &request, current.clone(), cancellation)
                .await
            {
                Ok(outcome) => outcome,
                Err(error) => failure(error),
            },
            Prepared::Tool(scope) => match scope
                .materialization
                .invoke(
                    request
                        .name
                        .as_str()
                        .expect("validated external operation name"),
                    request.input,
                    scope.context,
                )
                .await
            {
                Ok(settlement) => settlement
                    .output
                    .map(Outcome::Completed)
                    .or_else(|| settlement.error.map(Outcome::Failed))
                    .unwrap_or_else(|| {
                        Outcome::Completed(ToolOutput::from_result(&settlement.result).unwrap_or(
                            ToolOutput {
                                structured: settlement.result.to_json(),
                                content: Vec::new(),
                            },
                        ))
                    }),
                Err(materialization::Error::Execution(Failure::Cancelled)) => Outcome::Cancelled,
                Err(materialization::Error::Execution(Failure::Tool { message, error })) => {
                    Outcome::Failed(error.unwrap_or(session_error::Error {
                        r#type: "tool.error".into(),
                        message: message.into(),
                    }))
                }
                Err(materialization::Error::Execution(Failure::Defect(message))) => {
                    Outcome::Failed(session_error::Error {
                        r#type: "tool.defect".into(),
                        message: message.into(),
                    })
                }
                Err(materialization::Error::Storage(error)) => {
                    Outcome::Failed(session_error::Error {
                        r#type: "tool.storage".into(),
                        message: error.to_string().into(),
                    })
                }
            },
        };
        let outcome = self.settle(principal, outcome).await?;
        current().await.map_err(Error::Execution)?;
        Ok(outcome)
    }

    fn target_current(
        &self,
        admission: crate::dots::Admission,
        target: &session::Id,
        current: CurrentCheck,
    ) -> CurrentCheck {
        let sessions = self.sessions.clone();
        let target = target.clone();
        Arc::new(move || {
            let admission = admission.clone();
            let sessions = sessions.clone();
            let target = target.clone();
            let current = current.clone();
            Box::pin(async move {
                current().await?;
                admission
                    .validate(&sessions, Some(&target))
                    .await
                    .map_err(|_| Failure::Cancelled)
            })
        })
    }

    pub async fn cancel(
        &self,
        principal: &Principal,
        request_id: &LosslessString,
        current: CurrentCheck,
    ) -> Result<Outcome, Error> {
        if &principal.source.invocation_id != request_id {
            return Err(Error::Conflict);
        }
        current().await.map_err(Error::Execution)?;
        let row = self
            .sessions
            .cancel_external_invocation(
                principal.durable_key.clone(),
                chrono::Utc::now().timestamp_millis(),
            )
            .await?;
        match row.state.as_str() {
            Some("completed") => decode_completed(&row),
            Some("failed") => decode_failed(&row),
            Some("cancelled") => Ok(Outcome::Cancelled),
            Some("outcome_unknown") => Ok(Outcome::OutcomeUnknown),
            Some("admitted" | "dispatched") => {
                let active = self
                    .inflight
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .get(&principal.durable_key)
                    .cloned();
                if let Some(active) = &active {
                    active.cancellation.cancel();
                }
                if row.state.as_str() == Some("admitted") {
                    return self.settle(principal, Outcome::Cancelled).await;
                }
                if active.is_none() {
                    return self.settle(principal, Outcome::OutcomeUnknown).await;
                }
                Ok(Outcome::OutcomeUnknown)
            }
            _ => Err(Error::Record),
        }
    }

    fn reconcile(&self, id: &LosslessString) -> Result<Outcome, Error> {
        let row = self
            .sessions
            .external_invocation(id)?
            .ok_or(Error::Record)?;
        match row.state.as_str() {
            Some("completed") => decode_completed(&row),
            Some("failed") => decode_failed(&row),
            Some("cancelled") => Ok(Outcome::Cancelled),
            Some("dispatched" | "outcome_unknown") => Ok(Outcome::OutcomeUnknown),
            _ => Err(Error::Record),
        }
    }

    async fn settle(&self, principal: &Principal, outcome: Outcome) -> Result<Outcome, Error> {
        let (state, stored) = match &outcome {
            Outcome::Completed(output) => (
                "completed",
                Some(document(
                    ObjectEncoder::new()
                        .field("type", "completed")
                        .field(
                            "output",
                            &ObjectEncoder::new()
                                .field("structured", &output.structured)
                                .field("content", &output.content)
                                .finish(),
                        )
                        .finish(),
                )?),
            ),
            Outcome::Failed(error) => (
                "failed",
                Some(document(
                    ObjectEncoder::new()
                        .field("type", "failed")
                        .field("error", error)
                        .finish(),
                )?),
            ),
            Outcome::Cancelled => (
                "cancelled",
                Some(document(
                    ObjectEncoder::new().field("type", "cancelled").finish(),
                )?),
            ),
            Outcome::OutcomeUnknown => (
                "outcome_unknown",
                Some(document(
                    ObjectEncoder::new()
                        .field("type", "outcome_unknown")
                        .finish(),
                )?),
            ),
        };
        let row = match self
            .sessions
            .settle_external_invocation(
                principal.durable_key.clone(),
                state.into(),
                stored,
                chrono::Utc::now().timestamp_millis(),
            )
            .await
        {
            Ok(row) => row,
            Err(error) => {
                self.finish(&principal.durable_key);
                return Err(error.into());
            }
        };
        self.finish(&principal.durable_key);
        match row.state.as_str() {
            Some("completed") => decode_completed(&row),
            Some("failed") => decode_failed(&row),
            Some("cancelled") => Ok(Outcome::Cancelled),
            Some("outcome_unknown") => Ok(Outcome::OutcomeUnknown),
            _ => Err(Error::Record),
        }
    }

    fn finish(&self, id: &LosslessString) {
        if let Some(active) = self
            .inflight
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(id)
        {
            let _ = active.settled.send(true);
        }
    }
}

fn decode_completed(row: &ExternalInvocation) -> Result<Outcome, Error> {
    let value = row.outcome.as_ref().ok_or(Error::Record)?.domain()?;
    let path = JsonPath::default();
    let object = ObjectDecoder::new(value.as_value(), &path)?;
    let output: JsonValue = object.field("output")?;
    let object = ObjectDecoder::new(&output, &path)?;
    Ok(Outcome::Completed(ToolOutput {
        structured: object.field("structured")?,
        content: object.field::<Vec<ToolContent>>("content")?,
    }))
}

fn decode_failed(row: &ExternalInvocation) -> Result<Outcome, Error> {
    let value = row.outcome.as_ref().ok_or(Error::Record)?.domain()?;
    let path = JsonPath::default();
    let object = ObjectDecoder::new(value.as_value(), &path)?;
    Ok(Outcome::Failed(object.field("error")?))
}

struct Inflight<'a> {
    service: &'a Service,
    id: LosslessString,
}

impl Drop for Inflight<'_> {
    fn drop(&mut self) {
        self.service.finish(&self.id);
    }
}

async fn wait_for_settlement(
    receiver: &mut watch::Receiver<bool>,
    current: &CurrentCheck,
    cancellation: &Cancellation,
) -> Result<(), Error> {
    if !*receiver.borrow_and_update() {
        futures_util::select! {
            _ = receiver.changed().fuse() => {},
            _ = cancellation.cancelled().fuse() => return Err(Error::Execution(Failure::Cancelled)),
        }
        let _ = receiver.borrow_and_update();
    }
    current().await.map_err(Error::Execution)?;
    if cancellation.is_cancelled() {
        return Err(Error::Execution(Failure::Cancelled));
    }
    Ok(())
}

fn document(value: JsonValue) -> Result<Document<domain::Json>, Error> {
    Ok(Document::from_domain(&domain::Json::new(value)?)?)
}

fn failure(error: Failure) -> Outcome {
    match error {
        Failure::Cancelled => Outcome::Cancelled,
        Failure::Tool { message, error } => {
            Outcome::Failed(error.unwrap_or(session_error::Error {
                r#type: "tool.error".into(),
                message: message.into(),
            }))
        }
        Failure::Defect(message) => Outcome::Failed(session_error::Error {
            r#type: "tool.defect".into(),
            message: message.into(),
        }),
    }
}

fn unknown_tool() -> Outcome {
    Outcome::Failed(session_error::Error {
        r#type: "tool.unknown".into(),
        message: "Unknown external operation".into(),
    })
}

fn conflict() -> Outcome {
    Outcome::Failed(session_error::Error {
        r#type: "tool.conflict".into(),
        message: "Conflicting external operation".into(),
    })
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("external invocation target mismatch")]
    Target,
    #[error("invalid external invocation request")]
    Request,
    #[error("conflicting external invocation")]
    Conflict,
    #[error("external invocation capacity reached")]
    Capacity,
    #[error("invalid external invocation record")]
    Record,
    #[error(transparent)]
    Store(#[from] ycoding_store::Error),
    #[error(transparent)]
    Decode(#[from] ycoding_schema::DecodeError),
    #[error("external invocation execution failed")]
    Execution(Failure),
}
