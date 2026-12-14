use crate::{Domain, Error, Events, Location, Scope};
use prost::Message;
use ycoding_protocol::{OPERATIONS, domain_json, encode_lossless, limits, v5};

const MAX_SAFE: f64 = 9_007_199_254_740_991.0;

pub(crate) struct Request {
    pub(crate) operation: &'static v5::OperationDescriptor,
    pub(crate) scope: v5::Scope,
    pub(crate) payload: Vec<u8>,
    pub(crate) stream: Option<StreamPlan>,
}

pub(crate) enum StreamPlan {
    Public(v5::Scope),
    Index,
    Log {
        session: String,
        after: Option<u64>,
        follow: bool,
    },
}

impl StreamPlan {
    pub(crate) fn cursor(&self) -> Option<u64> {
        match self {
            Self::Public(_) | Self::Index => None,
            Self::Log { after, .. } => *after,
        }
    }

    pub(crate) fn scope(&self) -> v5::Scope {
        match self {
            Self::Public(scope) => scope.clone(),
            Self::Index => scope(v5::scope::Target::Machine(v5::Empty {})),
            Self::Log { session, .. } => scope(v5::scope::Target::Session(session.clone())),
        }
    }

    pub(crate) fn is_finite(&self) -> bool {
        matches!(self, Self::Log { follow: false, .. })
    }

    pub(crate) fn track_id(&self, subscription_id: &str) -> String {
        match self {
            Self::Index => "index".to_owned(),
            Self::Public(scope) => match &scope.target {
                Some(v5::scope::Target::Machine(_)) => "index".to_owned(),
                Some(v5::scope::Target::Session(session)) => format!("session/{session}/live"),
                _ => format!("global/{subscription_id}"),
            },
            Self::Log { session, .. } => format!("session/{session}/log/{subscription_id}"),
        }
    }

    pub(crate) fn is_index_or_global(&self) -> bool {
        match self {
            Self::Index => true,
            Self::Public(scope) => matches!(
                scope.target,
                Some(v5::scope::Target::Global(_) | v5::scope::Target::Machine(_))
            ),
            Self::Log { .. } => false,
        }
    }

    pub(crate) fn events(
        &mut self,
        batch: v5::EventBatch,
        epoch: &str,
        synced: &mut bool,
    ) -> Result<Events, Error> {
        let Self::Log {
            session,
            after,
            follow,
        } = self
        else {
            return decode_track_batch(batch, epoch);
        };
        if !batch.source_epoch.is_empty() && batch.source_epoch != epoch {
            return Err(Error::ResyncRequired(crate::SOURCE_CHANGED));
        }
        let mut events = Events::new();
        for record in batch.events {
            let event = decode(&record.event)?;
            let source = field(&event, "sourceEpoch");
            if source.is_some_and(|source| !is_text(source, epoch)) {
                return Err(Error::ResyncRequired(crate::SOURCE_CHANGED));
            }
            let cursor = {
                if *synced && !*follow {
                    return Err(Error::ResyncRequired("event after finite log watermark"));
                }
                let durable = record
                    .durable
                    .ok_or(Error::ResyncRequired("missing log position"))?;
                if durable.aggregate_id != *session
                    || !source.is_some_and(|source| is_text(source, epoch))
                {
                    return Err(Error::ResyncRequired("log owner changed"));
                }
                if field(&event, "type").is_some_and(|value| is_text(value, "log.synced")) {
                    let seq = field(&event, "seq").and_then(sequence);
                    if *synced
                        || !field(&event, "aggregateID").is_some_and(|id| is_text(id, session))
                        || seq.unwrap_or(0) != durable.sequence
                        || after.is_some_and(|after| seq.is_none_or(|seq| seq < after))
                    {
                        return Err(Error::ResyncRequired("log watermark changed"));
                    }
                    *synced = true;
                    if let Some(seq) = seq {
                        *after = Some(seq);
                    }
                    seq
                } else {
                    let payload_position = field(&event, "durable");
                    if !payload_position
                        .and_then(|position| field(position, "aggregateID"))
                        .is_some_and(|id| is_text(id, session))
                        || payload_position
                            .and_then(|position| field(position, "seq"))
                            .and_then(sequence)
                            != Some(durable.sequence)
                        || payload_position
                            .and_then(|position| field(position, "version"))
                            .and_then(sequence)
                            != Some(u64::from(durable.version))
                        || !field(&event, "id").is_some_and(|id| is_text(id, &record.event_id))
                    {
                        return Err(Error::ResyncRequired(
                            "log position disagrees with the event",
                        ));
                    }
                    if after.is_some_and(|after| durable.sequence <= after) {
                        continue;
                    }
                    *after = Some(durable.sequence);
                    Some(durable.sequence)
                }
            };
            events.push_back((event, cursor));
        }
        Ok(events)
    }
}

impl Request {
    pub(crate) fn new(
        name: &str,
        target: Scope,
        mut value: Domain,
        stream: bool,
    ) -> Result<Self, Error> {
        let operation = OPERATIONS
            .iter()
            .find(|descriptor| {
                descriptor.diagnostic_name == name
                    && descriptor
                        .roles
                        .contains(&(v5::PeerRole::LocalClient as i32))
            })
            .ok_or_else(|| Error::UnknownOperation(name.into()))?;
        if (operation.streaming == v5::Streaming::Events as i32) != stream {
            return Err(Error::WrongMethod {
                method: if stream { "call" } else { "subscribe" },
                operation: name.into(),
            });
        }
        if let Scope::Location(location) = &target {
            apply_location(operation, location, &mut value)?;
        }
        let target = match target {
            Scope::Global => v5::scope::Target::Global(v5::Empty {}),
            Scope::Machine => v5::scope::Target::Machine(v5::Empty {}),
            Scope::Location(location) => v5::scope::Target::Location(lossless(&location.directory)),
            Scope::Session(session) => v5::scope::Target::Session(session),
            Scope::Form(session) => v5::scope::Target::Form(session),
            Scope::GlobalForm(location) => v5::scope::Target::GlobalForm(v5::GlobalFormScope {
                directory: lossless(&location.directory),
                workspace_id: location.workspace_id.as_deref().map(lossless),
            }),
            Scope::Workspace(workspace) => v5::scope::Target::Workspace(workspace),
        };
        let (payload, stream) = if name == "event.subscribe" {
            let Domain::Object(fields) = &value else {
                return Err(Error::Domain("expected event subscription request"));
            };
            let Some((key, Domain::Object(selector))) =
                fields.first().filter(|_| fields.len() == 1)
            else {
                return Err(Error::Domain(
                    "expected exactly one event subscription scope",
                ));
            };
            if !key.iter().copied().eq("scope".encode_utf16()) {
                return Err(Error::Domain("expected event subscription scope"));
            }
            let selector = match selector.as_slice() {
                [(key, Domain::Object(global))]
                    if key.iter().copied().eq("global".encode_utf16()) && global.is_empty() =>
                {
                    scope(v5::scope::Target::Global(v5::Empty {}))
                }
                [(key, Domain::Text(session))]
                    if key.iter().copied().eq("session".encode_utf16()) =>
                {
                    let session = String::from_utf16(session)
                        .map_err(|_| Error::Domain("invalid event subscription Session"))?;
                    if session.is_empty() {
                        return Err(Error::Domain("invalid event subscription Session"));
                    }
                    scope(v5::scope::Target::Session(session))
                }
                _ => {
                    return Err(Error::Domain(
                        "expected a Global or Session event subscription target",
                    ));
                }
            };
            let payload = v5::EventSubscribeRequest {
                scope: selector.clone(),
            }
            .encode_to_vec();
            (payload, Some(StreamPlan::Public(selector)))
        } else if name == "index.subscribe" {
            let payload = domain_json::encode(
                &operation.request_type,
                &value,
                limits::INLINE_BODY_BYTES as usize,
            )
            .map_err(|error| Error::Domain(error.0))?;
            (payload, Some(StreamPlan::Index))
        } else {
            let payload = domain_json::encode(
                &operation.request_type,
                &value,
                limits::INLINE_BODY_BYTES as usize,
            )
            .map_err(|error| Error::Domain(error.0))?;
            let stream = if stream {
                let v5::scope::Target::Session(session) = &target else {
                    return Err(Error::Domain("Session log requires Session scope"));
                };
                let request: v5::SessionLogRequest = ycoding_protocol::decode_strict(&payload)
                    .map_err(|error| Error::Domain(error.0))?;
                if !ycoding_protocol::decode_lossless(&request.params.session_id, usize::MAX)
                    .is_ok_and(|units| units.into_iter().eq(session.encode_utf16()))
                {
                    return Err(Error::Domain(
                        "Session log scope and params.sessionID disagree",
                    ));
                }
                Some(StreamPlan::Log {
                    session: session.clone(),
                    after: request.query.after,
                    follow: request.query.follow.unwrap_or(false),
                })
            } else {
                None
            };
            (payload, stream)
        };
        Ok(Self {
            operation,
            scope: scope(target),
            payload,
            stream,
        })
    }

    pub(crate) fn reserve(&self, epoch: &str) -> u64 {
        frame_bytes(
            epoch,
            v5::LedgerClass::Normal,
            v5::frame::Body::Request(v5::Request {
                request_id: u64::MAX.to_string(),
                operation_id: self.operation.operation_id,
                scope: self.scope.clone(),
                payload: self.payload.clone(),
            }),
        )
    }
}

fn apply_location(
    operation: &v5::OperationDescriptor,
    location: &Location,
    request: &mut Domain,
) -> Result<(), Error> {
    let nested = |message: &str, key: &str| {
        domain_json::message(message)
            .and_then(|message| message.fields.iter().find(|field| field.name == key))
            .map(|field| field.target)
    };
    let selectors = [
        ("query", "workspace", "ycoding.v5.LocationQuery_location"),
        ("payload", "workspaceID", "ycoding.v5.Location_Ref"),
    ];
    for (outer, workspace_key, target) in selectors {
        if nested(&operation.request_type, outer).and_then(|message| nested(message, "location"))
            != Some(target)
        {
            continue;
        }
        if outer == "payload"
            && field(request, "payload")
                .and_then(|payload| field(payload, "parentID"))
                .is_some()
        {
            if location.workspace_id.is_some() {
                return Err(Error::Domain("a child Session inherits its Location"));
            }
            return Ok(());
        }
        let current = field(request, outer).and_then(|value| field(value, "location"));
        if let Some(directory) = current.and_then(|value| field(value, "directory"))
            && !is_text(directory, &location.directory)
        {
            return Err(Error::Domain(
                "Location scope and request directory disagree",
            ));
        }
        if let Some(selected) = current.and_then(|value| field(value, workspace_key))
            && location
                .workspace_id
                .as_deref()
                .is_none_or(|workspace| !is_text(selected, workspace))
        {
            return Err(Error::Domain(
                "Location scope and request workspace disagree",
            ));
        }
        if let Some(workspace) = &location.workspace_id {
            let outer = member(request, outer, Domain::Object(vec![]))?;
            let location = member(
                outer,
                "location",
                object([("directory", text(&location.directory))]),
            )?;
            member(location, workspace_key, text(workspace))?;
        }
        return Ok(());
    }
    if location.workspace_id.is_some() {
        return Err(Error::Domain(
            "operation has no request field for a Location workspace",
        ));
    }
    Ok(())
}

pub(crate) fn decode(payload: &v5::TypedPayload) -> Result<Domain, Error> {
    domain_json::decode(&payload.type_name, &payload.payload)
        .map_err(|error| Error::Domain(error.0))
}

pub(crate) fn decode_track_batch(batch: v5::EventBatch, epoch: &str) -> Result<Events, Error> {
    if !batch.source_epoch.is_empty() && batch.source_epoch != epoch {
        return Err(Error::ResyncRequired(crate::SOURCE_CHANGED));
    }
    let mut events = Events::new();
    for record in batch.events {
        let event = decode(&record.event)?;
        if let Some(v5::scope::Target::Session(session)) = &batch.scope.target
            && (record
                .durable
                .as_ref()
                .is_some_and(|position| position.aggregate_id != *session)
                || field(&event, "durable")
                    .and_then(|position| field(position, "aggregateID"))
                    .is_some_and(|id| !is_text(id, session)))
        {
            return Err(Error::ResyncRequired("event owner changed"));
        }
        if let Some(source) = field(&event, "sourceEpoch")
            && !is_text(source, epoch)
        {
            return Err(Error::ResyncRequired(crate::SOURCE_CHANGED));
        }
        events.push_back((event, None));
    }
    Ok(events)
}

pub(crate) fn subscription_id(value: &Domain) -> Result<String, Error> {
    let Some(Domain::Text(units)) = field(value, "subscription_id") else {
        return Err(Error::Domain("missing subscription identity"));
    };
    let id =
        String::from_utf16(units).map_err(|_| Error::Domain("invalid subscription identity"))?;
    if id.is_empty() {
        return Err(Error::Domain("empty subscription identity"));
    }
    Ok(id)
}

pub(crate) fn frame_bytes(epoch: &str, ledger: v5::LedgerClass, body: v5::frame::Body) -> u64 {
    v5::Frame {
        revision: limits::REVISION as u32,
        connection_epoch: Some(epoch.into()),
        ledger: Some(ledger as i32),
        delivery_ordinal: Some(u64::MAX),
        tiny_consumed_through: Some(u64::MAX),
        body: Some(body),
    }
    .encoded_len() as u64
}

pub(crate) fn scope(target: v5::scope::Target) -> v5::Scope {
    v5::Scope {
        target: Some(target),
    }
}

fn lossless(value: &str) -> v5::LosslessString {
    encode_lossless(&value.encode_utf16().collect::<Vec<_>>())
}

pub(crate) fn field<'a>(value: &'a Domain, name: &str) -> Option<&'a Domain> {
    let Domain::Object(entries) = value else {
        return None;
    };
    entries
        .iter()
        .find(|(key, _)| key.iter().copied().eq(name.encode_utf16()))
        .map(|(_, value)| value)
}

fn member<'a>(value: &'a mut Domain, name: &str, default: Domain) -> Result<&'a mut Domain, Error> {
    let Domain::Object(entries) = value else {
        return Err(Error::Domain("expected request object"));
    };
    let index = entries
        .iter()
        .position(|(key, _)| key.iter().copied().eq(name.encode_utf16()))
        .unwrap_or_else(|| {
            entries.push((name.encode_utf16().collect(), default));
            entries.len() - 1
        });
    Ok(&mut entries[index].1)
}

pub(crate) fn object<const N: usize>(fields: [(&str, Domain); N]) -> Domain {
    Domain::Object(
        fields
            .into_iter()
            .map(|(key, value)| (key.encode_utf16().collect(), value))
            .collect(),
    )
}

pub(crate) fn text(value: &str) -> Domain {
    Domain::Text(value.encode_utf16().collect())
}

fn is_text(value: &Domain, target: &str) -> bool {
    matches!(value, Domain::Text(units) if units.iter().copied().eq(target.encode_utf16()))
}

fn sequence(value: &Domain) -> Option<u64> {
    match value {
        Domain::Number(value) if value.fract() == 0.0 && (0.0..=MAX_SAFE).contains(value) => {
            Some(*value as u64)
        }
        _ => None,
    }
}
