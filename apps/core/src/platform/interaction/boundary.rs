use super::{Authority, Control, Error, Operation, text, validation};
use crate::platform::computer::boundary::{Context, Held, Permission, Policy, Review};
use serde_json::{Value, json};
use std::sync::{Arc, LazyLock};
use url::Url;

pub fn decode_input(input: &Value) -> Result<(), Error> {
    static INPUT: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
        let contract: Value =
            serde_json::from_str(include_str!("../../tools/builtin/interaction.tool.json"))
                .expect("tool contract");
        super::validation::compile(&contract["inputSchema"])
    });
    if INPUT.is_valid(input) {
        Ok(())
    } else {
        Err(Error("invalid"))
    }
}
pub async fn execute(
    authority: &Arc<Authority>,
    policy: &dyn Policy,
    context: &Context,
    input: Value,
) -> Result<Value, String> {
    decode_input(&input).map_err(|e| e.to_string())?;
    let session = &context.owner.session_id;
    if !authority.usable(session) {
        authority.revoke(session);
        return Err("Interaction is unavailable for this Session".into());
    }
    let operation = text(&input, "operation");
    if operation == "status" {
        return Ok(json!({"type":"status","status":authority.status(session)}));
    }
    if operation == "request" {
        let selection = &input["selection"];
        let url = selection["url"]
            .as_str()
            .map(Url::parse)
            .transpose()
            .map_err(|_| "Interaction requires a valid HTTP(S) URL")?;
        let resource = url
            .as_ref()
            .map(|u| format!("{}{}", u.origin().ascii_serialization(), u.path()))
            .unwrap_or_else(|| text(selection, "platform").to_owned());
        let metadata = json!({"operation":"request","operationDigest":digest(selection)});
        let mut resources = vec![resource.clone()];
        if let Some(bundle) = selection["bundleID"].as_str() {
            resources.push(bundle.to_owned());
        }
        permission(policy, context, "interaction", resources, metadata.clone()).await?;
        if let Some(bundle) = selection["bundleID"].as_str() {
            permission(
                policy,
                context,
                "computer",
                vec![bundle.to_owned()],
                metadata,
            )
            .await?;
            return request_window(authority, policy, context, selection).await;
        }
        let _held = if url.is_some() {
            Some(Held(
                policy
                    .review(
                        context,
                        Review {
                            action: "browser_owned_open".into(),
                            resources: vec![resource],
                            metadata,
                            skip_review: false,
                        },
                    )
                    .await?,
            ))
        } else {
            None
        };
        return Ok(
            json!({"type":"status","status":authority.request(session,selection.clone()).map_err(|e|e.to_string())?}),
        );
    }
    let generation = text(&input, "generation");
    if operation == "stop" {
        let bundle = {
            let state = authority.state.lock().unwrap_or_else(|e| e.into_inner());
            let entry = state
                .entries
                .get(session)
                .filter(|entry| {
                    entry.key == "macos"
                        && entry.control == Control::Background
                        && entry.current(generation)
                })
                .ok_or("No background Mac window matches this generation")?;
            entry
                .target
                .as_ref()
                .and_then(|t| t["bundleID"].as_str())
                .ok_or("Missing Mac window")?
                .to_owned()
        };
        let metadata = json!({"operation":"stop","operationDigest":digest(&input)});
        permission(
            policy,
            context,
            "interaction",
            vec!["macos".into(), bundle.clone()],
            metadata.clone(),
        )
        .await?;
        permission(policy, context, "computer", vec![bundle], metadata).await?;
        if !authority.stop(session, generation) {
            return Err("The Mac window grant changed before Stop".into());
        }
        return Ok(json!({"type":"status","status":authority.status(session)}));
    }
    let paused_status = || {
        let status = authority.status(session);
        (status["state"] == "paused" && status["generation"] == generation).then_some(status)
    };
    if let Some(current) = paused_status() {
        return Ok(if operation == "run" {
            json!({"type":"script","result":{"outcome":"paused","reason":current["reason"]}})
        } else {
            json!({"type":"status","status":current})
        });
    }
    let target = authority
        .target(session, generation)
        .ok_or("No active Interaction matches this generation")?;
    let macos = target["kind"] == "macos-window";
    if operation == "run" && macos {
        return Ok(json!({"type":"script","result":{"outcome":"refused","reason":"unsupported"}}));
    }
    let resource = if macos {
        text(&target, "bundleID").to_owned()
    } else {
        format!("{}{}", text(&target, "origin"), text(&target, "pathname"))
    };
    let action = input.get("action");
    let script = input.get("script");
    let mut resources = vec![resource];
    if let Some(action) = action
        && action["type"] == "navigate"
    {
        let destination = Url::parse(text(action, "url"))
            .map_err(|_| "Interaction requires a valid HTTP(S) navigation URL")?;
        if macos || destination.origin().ascii_serialization() != text(&target, "origin") {
            return Err("Navigation is outside the granted origin".into());
        }
        resources.push(format!(
            "{}{}",
            destination.origin().ascii_serialization(),
            destination.path()
        ));
    }
    let mut identity = json!({"generation":generation});
    if let Some(action) = action {
        identity["action"] = action.clone();
    }
    if let Some(script) = script {
        identity["script"] = script.clone();
    }
    let operation = action.map(|a| text(a, "type")).unwrap_or(operation);
    let metadata = json!({"operation":operation,"operationDigest":digest(&identity)});
    permission(
        policy,
        context,
        "interaction",
        resources.clone(),
        metadata.clone(),
    )
    .await?;
    if macos {
        permission(
            policy,
            context,
            "computer",
            resources.clone(),
            metadata.clone(),
        )
        .await?;
    } else {
        permission(
            policy,
            context,
            "browser_read",
            resources.clone(),
            metadata.clone(),
        )
        .await?;
        if let Some(action) = action {
            permission(
                policy,
                context,
                if action["type"] == "navigate" {
                    "browser_navigate"
                } else {
                    "browser_interact"
                },
                resources.clone(),
                metadata.clone(),
            )
            .await?;
        }
        if let Some(script) = script {
            let mut metadata = metadata.clone();
            let source = text(script, "source");
            metadata["mode"] = script["mode"].clone();
            metadata["sourceDigest"] =
                json!(crate::resources::memory::format::sha256(source.as_bytes()));
            metadata["sourcePreview"] = json!(
                source
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(200)
                    .collect::<String>()
            );
            permission(
                policy,
                context,
                "browser_script",
                resources.clone(),
                metadata,
            )
            .await?;
        }
    }
    match text(&input, "operation") {
        "observe" => {
            let result = authority.observe(session, generation).await;
            if let Err(Error("paused")) = result
                && let Some(status) = paused_status()
            {
                return Ok(json!({"type":"status","status":status}));
            }
            let observed =
                result.map_err(|_| "Interaction observation was withheld or became stale")?;
            let mut observation = json!({"revision":observed["revision"],"elements":observed["elements"],"intent":observed["intent"]});
            if let Some(postcondition) = observed.get("postcondition") {
                observation["postcondition"] = postcondition.clone();
            }
            return Ok(json!({"type":"observation","observation":observation}));
        }
        "highlight" => {
            return Ok(json!({"type":"highlight","result":authority
                .highlight(
                    session,
                    generation,
                    input["revision"].as_u64().ok_or("Invalid revision")?,
                    input["overlay"].clone(),
                )
                .await}));
        }
        "confirm" => {
            if !macos {
                permission(policy, context, "browser_irreversible", resources, metadata).await?;
            }
            return authority
                .confirm_by_permission(
                    session,
                    generation,
                    input["revision"].as_u64().ok_or("Invalid revision")?,
                    input["action"].clone(),
                )
                .map(|refused| {
                    refused.map_or_else(
                        || json!({"type":"confirmed"}),
                        |result| json!({"type":"result","result":result}),
                    )
                })
                .map_err(|_| {
                    "Interaction confirmation is unavailable for this action and revision".into()
                });
        }
        _ => {}
    }
    let _held = Held(
        policy
            .review(
                context,
                Review {
                    action: if macos {
                        "computer"
                    } else if target["kind"] == "chrome-tab" {
                        "browser_profile_mutation"
                    } else {
                        "browser_mutation"
                    }
                    .into(),
                    resources,
                    metadata,
                    skip_review: false,
                },
            )
            .await?,
    );
    let revision = input["revision"].as_u64().ok_or("Invalid revision")?;
    if text(&input, "operation") == "run" {
        return Ok(
            json!({"type":"script","result":authority.run(session,generation,revision,input["script"].clone()).await.map_err(|_|"The script outcome is uncertain and control was revoked; do not repeat it")?}),
        );
    }
    let hash = digest(&json!([context.message_id, context.owner.call_id]));
    let call_id = format!(
        "{}-{}-4{}-8{}-{}",
        &hash[..8],
        &hash[8..12],
        &hash[13..16],
        &hash[17..20],
        &hash[20..32]
    );
    Ok(
        json!({"type":"result","result":authority.propose(session,generation,revision,&call_id,input["action"].clone(),input["intent"].as_u64(),input.get("expect").cloned()).await}),
    )
}
async fn request_window(
    authority: &Arc<Authority>,
    policy: &dyn Policy,
    context: &Context,
    selection: &Value,
) -> Result<Value, String> {
    let session = &context.owner.session_id;
    let bundle = text(selection, "bundleID");
    if !validation::allows_bundle(bundle) {
        return Ok(json!({"type":"windows","windows":[]}));
    }
    let launch = selection["launch"] == true;
    let _launch = if launch {
        Some(
            authority
                .launching
                .try_lock()
                .ok_or("A Mac app launch is already in progress")?,
        )
    } else {
        None
    };
    let driver = authority
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drivers
        .get("macos")
        .cloned();
    let Some(driver) = driver else {
        return Ok(json!({"type":"status","status":{"state":"unavailable"}}));
    };
    const UNKNOWN_LAUNCH: &str = "Mac app launch outcome unknown; do not retry";
    let inventory = async |purpose: &str| -> Result<Vec<Value>, String> {
        let discovery =
            json!({"purpose":purpose,"selection":{"platform":"macos","bundleID":bundle}});
        let result = crate::exec::timeout(
            authority.options.timeout,
            driver.call(Operation::Inventory, discovery, super::signal()),
        )
        .await
        .map_err(|_| {
            if purpose == "launch" {
                UNKNOWN_LAUNCH
            } else {
                "Mac window discovery timed out"
            }
        })?
        .map_err(|e| {
            if purpose == "launch" && e.0 == "uncertain" {
                UNKNOWN_LAUNCH.to_owned()
            } else {
                e.to_string()
            }
        })?;
        let state = authority.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed
            || !state
                .drivers
                .get("macos")
                .is_some_and(|live| Arc::ptr_eq(live, &driver))
        {
            return Err("Mac window discovery was disconnected".into());
        }
        drop(state);
        if !authority.usable(session) {
            return Err("Interaction is unavailable for this Session".into());
        }
        let mut windows = result
            .as_array()
            .filter(|rows| rows.len() <= 64)
            .ok_or("Invalid Mac window inventory")?
            .iter()
            .filter(|window| {
                window["bundleID"] == selection["bundleID"]
                    && validation::allows_target("macos", window)
            })
            .cloned()
            .collect::<Vec<_>>();
        windows.sort_by(|a, b| text(a, "id").cmp(text(b, "id")));
        if windows
            .windows(2)
            .any(|pair| pair[0]["id"] == pair[1]["id"])
        {
            return Err("Duplicate Mac window identity".into());
        }
        Ok(windows)
    };
    let mut windows = inventory("windows").await?;
    if launch && windows.is_empty() {
        let available = || {
            let status = authority.status(session);
            status["state"] == "unavailable"
                || (status["state"] == "stopped" && status["cleanup"] == "complete")
        };
        if !available() {
            return Err("Stop the current Interaction before launching another app".into());
        }
        let resource = format!("macos.bundle_id/{bundle}/launch");
        let metadata = json!({"operation":"launch","operationDigest":digest(selection),"platform":"macos","identity":{"kind":"macos.bundle_id","value":bundle}});
        permission(
            policy,
            context,
            "computer",
            vec![resource.clone()],
            metadata.clone(),
        )
        .await?;
        let _held = Held(
            policy
                .review(
                    context,
                    Review {
                        action: "computer".into(),
                        resources: vec![resource],
                        metadata,
                        skip_review: false,
                    },
                )
                .await?,
        );
        if !available() || !authority.usable(session) {
            return Err("Interaction changed before Mac app launch".into());
        }
        windows = inventory("launch").await?;
    }
    let target = match (selection.get("targetID"), windows.as_slice()) {
        (Some(id), _) => windows
            .iter()
            .find(|w| w["id"] == *id)
            .ok_or("The requested Mac window is not available")?,
        (None, [window]) => window,
        (None, _) => {
            let choices = windows
                .iter()
                .map(|w| json!({"targetID":w["id"],"label":w["label"]}))
                .collect::<Vec<_>>();
            return Ok(json!({"type":"windows","windows":choices}));
        }
    };
    let status = authority
        .open(
            session,
            json!({"platform":"macos"}),
            Control::Background,
            Some(target),
        )
        .map_err(|e| e.to_string())?;
    Ok(json!({"type":"status","status":status}))
}

async fn permission(
    policy: &dyn Policy,
    context: &Context,
    action: &str,
    resources: Vec<String>,
    metadata: Value,
) -> Result<(), String> {
    policy
        .permission(
            context,
            Permission {
                action: action.into(),
                resources,
                save: vec![],
                metadata,
                consume_review: true,
            },
        )
        .await
        .map_err(Into::into)
}
fn digest(value: &Value) -> String {
    crate::resources::memory::format::sha256(value.to_string().as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_input_contract_accepts_unicode_text_and_rejects_control_characters() {
        let id = "123e4567-e89b-42d3-a456-426614174000";
        let perform = |action: Value| json!({"operation": "perform", "generation": id, "revision": 1, "action": action});
        let actions = |text: &str| {
            [
                json!({"platform": "chrome", "type": "fill", "elementID": id, "text": text}),
                json!({"platform": "macos", "type": "setValue", "elementID": id, "text": text}),
            ]
        };
        for accepted in [
            "",
            "plain",
            "h\u{e9}llo w\u{f6}rld",
            "日本語のテキスト",
            "emoji 😀",
            "\u{85}\u{2028}",
        ] {
            for action in actions(accepted) {
                assert!(decode_input(&perform(action)).is_ok(), "{accepted:?}");
            }
        }
        for rejected in [
            "\u{0}",
            "a\u{1f}b",
            "\u{7f}",
            "tab\there",
            "line\nbreak",
            "cr\r",
        ] {
            for action in actions(rejected) {
                assert!(decode_input(&perform(action)).is_err(), "{rejected:?}");
            }
        }
    }
}
