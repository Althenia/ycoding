use crate::session::{
    generation_meter::Outcome, key, projector, prompt_cache, provider_request, store::Service,
    usage,
};
use ycoding_ai::llm;
use ycoding_schema::{
    DomainEncode, JsonValue, model, provider, provider_request::Id, session, stringify_json,
};
use ycoding_store::{
    Error,
    resources::{RequestTable, UsageAnalyticsRequestTable},
    session::NewEvent,
};

pub(crate) const AGENT: &str = "voice";
pub(crate) const SOURCE: &str = "prompt";

pub struct Response<'a> {
    pub conversation_id: &'a str,
    pub response_id: &'a str,
    pub provider: &'a str,
    pub model: &'a str,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
}

pub async fn record(
    sessions: &Service,
    session_id: &session::Id,
    response: Response<'_>,
) -> Result<bool, Error> {
    if response.conversation_id.is_empty()
        || response.response_id.is_empty()
        || [response.provider, response.model].iter().any(|id| {
            id.is_empty()
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._/".contains(&b))
        })
    {
        return Err(Error::Rejected("Invalid voice usage identity"));
    }
    let digest = prompt_cache::sha256(&stringify_json(&JsonValue::Array(vec![
        session_id.encode(),
        response.conversation_id.encode(),
        response.response_id.encode(),
    ])));
    let id = Id::new(format!("prq_voice_{digest}")).map_err(projector::record_error)?;
    let begin = provider_request::Begin {
        session: session_id.clone(),
        model: model::Ref {
            id: response.model.into(),
            provider_id: provider::Id(response.provider.into()),
            variant: None,
            profile: None,
        },
        route_id: AGENT.into(),
        connection_identity_digest: None,
        prompt_cache_key: digest,
        system_digest: prompt_cache::system_digest(&[]),
        tool_digest: prompt_cache::tool_digest(&[]),
    };
    let count = |value: u64| {
        (value <= 9_007_199_254_740_991)
            .then_some(value as f64)
            .ok_or(Error::Rejected("Invalid voice token count"))
    };
    let cache = response.cached_input_tokens.map(count).transpose()?;
    let input = response.input_tokens.map(count).transpose()?;
    if input.zip(cache).is_some_and(|(total, read)| total < read) {
        return Err(Error::Rejected("Invalid voice cache token count"));
    }
    let report = llm::Usage {
        input_tokens: input,
        non_cached_input_tokens: input.map(|total| total - cache.unwrap_or_default()),
        cache_read_input_tokens: cache,
        output_tokens: response.output_tokens.map(count).transpose()?,
        ..Default::default()
    };
    sessions
        .client
        .submit(move |tx| {
            let identity = key(id.as_lossless());
            if tx.get::<RequestTable>(&identity)?.is_some()
                || tx.get::<UsageAnalyticsRequestTable>(&identity)?.is_some()
            {
                return Ok(false);
            }
            let session = begin.session.as_lossless();
            let (request, _) = provider_request::reserve(tx, session)?;
            let time = chrono::Utc::now().timestamp_millis();
            let fields = provider_request::request_fields(
                &begin,
                &id,
                request,
                &provider_request::Completion {
                    outcome: Outcome::Completed,
                    source: SOURCE,
                    agent: &AGENT.into(),
                    invalidation: "provider-not-reported",
                    continuation: "full",
                    attempts: 1,
                    cache_read_reported: cache.map(|_| true),
                    cache_write_reported: None,
                    usage_reported: usage::reported(Some(&report)),
                    timing: None,
                    cost: None,
                    tokens: &usage::tokens(Some(&report)),
                    time,
                },
            );
            projector::append(
                tx,
                &NewEvent {
                    id: projector::random_event_id()?.as_lossless().clone(),
                    aggregate_id: session.clone(),
                    type_: "session.provider.request.recorded.2".into(),
                    data: fields.field("sessionID", session).finish(),
                    created: time,
                },
            )?;
            Ok(true)
        })?
        .await
}
