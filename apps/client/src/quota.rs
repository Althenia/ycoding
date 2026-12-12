use serde_json::Value;

pub fn dashboard_forecast<'a>(
    providers: &[Value],
    forecasts: &'a [Value],
    provider: &Value,
    window: &Value,
) -> Option<&'a Value> {
    if !matches!(provider["status"].as_str(), Some("available" | "stale"))
        || provider["source"] == "local_session"
    {
        return None;
    }
    let provider_id = provider["providerID"].as_str()?;
    let profile = provider["profile"].as_str();
    let id = window["id"].as_str()?;
    let unit = window["unit"].as_str()?;
    let same_provider = |value: &Value| {
        value["providerID"].as_str() == Some(provider_id) && value["profile"].as_str() == profile
    };
    let window_count = providers
        .iter()
        .filter(|value| value["source"] != "local_session" && same_provider(value))
        .flat_map(|value| value["windows"].as_array().into_iter().flatten())
        .filter(|value| value["id"].as_str() == Some(id) && value["unit"].as_str() == Some(unit))
        .take(2)
        .count();
    if window_count != 1 {
        return None;
    }
    let mut candidates = forecasts.iter().filter(|value| {
        same_provider(value)
            && value["windowID"].as_str() == Some(id)
            && value["unit"].as_str() == Some(unit)
    });
    let estimate = candidates.next()?;
    candidates.next().is_none().then_some(estimate)
}
