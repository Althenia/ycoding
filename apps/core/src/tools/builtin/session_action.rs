use crate::tools::{
    context::{Context, policy::LeafPolicy},
    registry::Failure,
};
use ycoding_ai::llm::ToolOutput;
use ycoding_schema::{
    JsonPath, JsonValue, ObjectDecoder,
    llm::{ToolContent, ToolTextContent},
};

pub(super) fn decode(value: &JsonValue) -> Result<ObjectDecoder<'_>, Failure> {
    static PATH: std::sync::LazyLock<JsonPath> = std::sync::LazyLock::new(JsonPath::default);
    ObjectDecoder::new(value, &PATH).map_err(invalid)
}
pub(super) fn invalid(error: ycoding_schema::DecodeError) -> Failure {
    Failure::message(format!("Invalid tool input: {error}"))
}
pub(super) fn output(
    value: JsonValue,
    text: impl Into<ycoding_schema::LosslessString>,
) -> ToolOutput {
    ToolOutput {
        structured: value,
        content: vec![ToolContent::Text(ToolTextContent { text: text.into() })],
    }
}
pub(super) async fn permit(
    policy: &LeafPolicy,
    context: &Context,
    action: &str,
    resource: &str,
    save: bool,
    error: &str,
) -> Result<(), Failure> {
    policy
        .assert(
            context,
            action,
            vec![resource.into()],
            if save { vec![resource.into()] } else { vec![] },
            None,
        )
        .await
        .map_err(|failure| match failure {
            Failure::Cancelled | Failure::Defect(_) => failure,
            _ => Failure::message(error),
        })
}

pub(super) async fn authorize_control(
    policy: &LeafPolicy,
    context: &Context,
    tool: &str,
    action: &str,
    input: &JsonValue,
) -> Result<crate::process::guardrails::Reservation, Failure> {
    use crate::session::prompt_cache::{canonical_json, sha256};
    let mut metadata = ycoding_schema::JsonObject::new();
    metadata.insert(
        "inputDigest".into(),
        JsonValue::String(sha256(&canonical_json(input)).into()),
    );
    policy
        .assert(
            context,
            tool,
            vec![action.into()],
            vec![],
            Some(metadata.clone()),
        )
        .await?;
    let reservation = policy
        .reserve(context, tool, vec![action.into()], Some(metadata))
        .await?;
    let permissions = policy.permissions.clone();
    let id = context.session_id.clone();
    let agent = context.agent.clone();
    let tool = tool.into();
    let action = action.into();
    let effect = crate::exec::spawn_read_blocking(move || {
        permissions.evaluate_effective(&id, Some(&agent), &tool, &action)
    })
    .await
    .map_err(|_| Failure::Defect("Session policy unavailable".into()))?;
    if !matches!(effect, Ok(effect) if effect != crate::tools::policy::Effect::Deny) {
        return Err(Failure::message("Session control denied"));
    }
    if context.cancellation.is_cancelled() || !context.is_current().await {
        return Err(Failure::Cancelled);
    }
    Ok(reservation)
}
