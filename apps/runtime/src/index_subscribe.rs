use crate::{
    convert,
    dispatch::{Failure, Invocation},
    ids,
};
use ycoding_protocol::v5;

pub async fn subscribe(
    invocation: Invocation,
    _request: v5::IndexSubscribeRequest,
) -> Result<v5::IndexSubscribeResult, Failure> {
    let _ = invocation.core()?;
    Ok(v5::IndexSubscribeResult {
        subscription_id: convert::text(&format!(
            "{}_{}",
            invocation.connection_id,
            ids::subscription_id()
        )),
    })
}

pub async fn unsubscribe(
    invocation: Invocation,
    request: v5::IndexUnsubscribeRequest,
) -> Result<v5::IndexUnsubscribeResult, Failure> {
    let subscription_id = convert::domain(&request.subscription_id)?
        .to_utf8()
        .map_err(|_| Failure::Invalid("invalid subscription".into()))?;
    if subscription_id.is_empty() {
        return Err(Failure::Invalid("invalid subscription".into()));
    }
    if !invocation
        .environment
        .subscriptions
        .end(&invocation.connection_id, &subscription_id)
    {
        return Err(Failure::Invalid("unknown subscription".into()));
    }
    Ok(v5::IndexUnsubscribeResult {})
}
