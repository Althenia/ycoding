use super::{call, catalog};
use crate::{Dispatcher, Environment, dispatch::ExternalAdmission};
use std::{path::PathBuf, sync::Arc};
use ycoding_core::{
    tools::{code_mode::Cancellation, context::CurrentCheck, external, registry::Failure},
    ycoding_ai::llm::{ToolDefinition, ToolOutput},
    ycoding_schema::{JsonValue, LosslessString, ObjectEncoder},
};

mod native;

pub(crate) fn unresolved_root(name: &str) -> bool {
    native::matches(name)
}

pub(crate) fn application_id(
    name: &str,
    input: &JsonValue,
    wire_id: &str,
) -> Result<LosslessString, ()> {
    if !Controls::is_mutating(name) {
        return Ok(wire_id.into());
    }
    match input {
        JsonValue::Object(fields) => match fields.get(&"requestID".into()) {
            Some(JsonValue::String(id)) if !id.is_empty() && id.len() <= 256 => Ok(id.clone()),
            _ => Err(()),
        },
        _ => Err(()),
    }
}

pub(crate) fn outcome(outcome: external::Outcome) -> (JsonValue, bool) {
    match outcome {
        external::Outcome::Completed(ToolOutput {
            structured,
            content,
        }) if content.is_empty() => (
            call::complete(structured).unwrap_or_else(|_| {
                call::engine_failure("message_too_large", "Result is too large")
            }),
            false,
        ),
        external::Outcome::Completed(output) => (
            ObjectEncoder::new()
                .field("content", &output.content)
                .field("structuredContent", &output.structured)
                .finish(),
            false,
        ),
        external::Outcome::Failed(error) => (
            call::engine_failure(
                error.r#type.as_str().unwrap_or("tool_error"),
                error.message.as_str().unwrap_or("Tool failed"),
            ),
            false,
        ),
        external::Outcome::Cancelled => (
            call::engine_failure("cancelled", "The request was cancelled"),
            false,
        ),
        external::Outcome::OutcomeUnknown => (
            call::engine_failure(
                "outcome_unknown",
                "The request may have been dispatched; inspect current state before retrying",
            ),
            true,
        ),
    }
}

pub(crate) fn catalog(definitions: Vec<ToolDefinition>) -> JsonValue {
    JsonValue::Array(
        definitions
            .into_iter()
            .map(|definition| {
                let annotations = tool_annotations(definition.name.as_str().unwrap_or(""));
                ObjectEncoder::new()
                    .field("name", &definition.name)
                    .field("description", &definition.description)
                    .field("inputSchema", &definition.input_schema)
                    .optional("outputSchema", &definition.output_schema)
                    .field("annotations", &annotations)
                    .finish()
            })
            .collect(),
    )
}

fn tool_annotations(name: &str) -> JsonValue {
    let (read_only, destructive, idempotent) = match name {
        "session_tools_list" | "events_list" | "events_subscriptions" | "events_wait" => {
            (true, false, true)
        }
        "events_subscribe"
        | "events_unsubscribe"
        | "task_delegate"
        | "dot_session_ensure"
        | "project_promote_master"
        | "project_member_create"
        | "session_rename"
        | "session_archive"
        | "session_unarchive" => (false, false, true),
        "session_remove" | "project_member_delete" | "session_tool_call" => (false, true, false),
        _ => match direct_spec(name) {
            Some(spec) => (!spec.tool.mutation, spec.tool.mutation, !spec.tool.mutation),
            None => (false, true, false),
        },
    };
    ObjectEncoder::new()
        .field("readOnlyHint", &read_only)
        .field("destructiveHint", &destructive)
        .field("idempotentHint", &idempotent)
        .field("openWorldHint", &false)
        .finish()
}

pub(crate) struct Controls {
    dispatcher: Arc<Dispatcher>,
    environment: Arc<Environment>,
    home: Option<PathBuf>,
}

impl Controls {
    pub(crate) fn new(dispatcher: Arc<Dispatcher>, environment: Arc<Environment>) -> Self {
        let home = environment
            .services
            .core
            .as_ref()
            .and_then(|core| core.roots.as_ref())
            .map(|roots| roots.home.clone());
        Self {
            dispatcher,
            environment,
            home,
        }
    }

    pub(crate) fn is_mutating(name: &str) -> bool {
        match name {
            "session_tools_list" | "events_list" | "events_subscriptions" | "events_wait" => false,
            "session_tool_call"
            | "events_subscribe"
            | "events_unsubscribe"
            | "dot_session_ensure"
            | "project_promote_master"
            | "project_member_create"
            | "project_member_delete"
            | "project_delete" => true,
            _ => native::matches(name) || direct_spec(name).is_some_and(|spec| spec.tool.mutation),
        }
    }

    pub(crate) fn definitions() -> Vec<ToolDefinition> {
        definitions()
    }

    pub(crate) async fn invoke_local(
        &self,
        request_id: &LosslessString,
        name: &str,
        arguments: &JsonValue,
        cancellation: Cancellation,
    ) -> Option<external::Outcome> {
        let spec = direct_spec(name)?;
        let input = control_input(spec, arguments);
        if let Err(error) = call::validate_direct(spec, &input) {
            return Some(external::Outcome::Failed(
                ycoding_core::ycoding_schema::session_error::Error {
                    r#type: "tool.invalid_arguments".into(),
                    message: format!("{error:?}").into(),
                },
            ));
        }
        Some(
            call::run_direct(
                self.dispatcher.clone(),
                self.environment.clone(),
                self.home.as_deref(),
                request_id,
                spec,
                &input,
                cancellation,
                None,
            )
            .await,
        )
    }
}

impl external::Controls for Controls {
    fn catalog(&self) -> Vec<ToolDefinition> {
        definitions()
    }

    fn validate<'a>(
        &'a self,
        principal: &'a external::Principal,
        request: &'a external::Request,
        current: CurrentCheck,
        cancellation: Cancellation,
    ) -> external::ExternalFuture<'a, ()> {
        Box::pin(async move {
            current().await?;
            if cancellation.is_cancelled() {
                return Err(Failure::Cancelled);
            }
            let name = request.name.as_str().unwrap_or("");
            let native = native::matches(name);
            ExternalAdmission::new(
                principal.admission()?,
                if native { None } else { request.target.clone() },
            )
            .validate(&self.environment)
            .await
            .map_err(|_| Failure::message("Native authority is unavailable"))?;
            if native {
                return native::validate(request);
            }
            let Some(spec) = direct_spec(name) else {
                return Err(Failure::message("Unknown direct control"));
            };
            if spec.tool.mutation
                && application_id(spec.tool.name, &request.input, "") != Ok(request.id.clone())
            {
                return Err(Failure::message(
                    "Mutating direct control requestID does not match its application identity",
                ));
            }
            call::validate_direct(spec, &control_input(spec, &request.input))
        })
    }

    fn invoke<'a>(
        &'a self,
        principal: &'a external::Principal,
        request: &'a external::Request,
        current: CurrentCheck,
        cancellation: Cancellation,
    ) -> external::ExternalFuture<'a, external::Outcome> {
        Box::pin(async move {
            current().await?;
            if cancellation.is_cancelled() {
                return Err(Failure::Cancelled);
            }
            let name = request.name.as_str().unwrap_or("");
            if native::matches(name) {
                return Ok(native::invoke(principal, request).await);
            }
            let spec =
                direct_spec(name).ok_or_else(|| Failure::message("Unknown direct control"))?;
            let external = ExternalAdmission::new(principal.admission()?, request.target.clone());
            Ok(call::run_direct(
                self.dispatcher.clone(),
                self.environment.clone(),
                self.home.as_deref(),
                &request.id,
                spec,
                &control_input(spec, &request.input),
                cancellation,
                Some(external),
            )
            .await)
        })
    }
}

fn definitions() -> Vec<ToolDefinition> {
    let mut definitions = catalog::direct_specs()
        .iter()
        .filter(|spec| spec.tool.name != "session_create")
        .map(|spec| ToolDefinition {
            name: direct_name(spec).into(),
            description: if spec.tool.name == catalog::DIRECTORY {
                "Create a root Session in an existing absolute directory admitted by native Dot authority. Supply a client-generated Session ID and retry an uncertain create with the same ID and directory."
            } else {
                spec.description
            }
            .into(),
            input_schema: control_schema(spec),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        })
        .collect::<Vec<_>>();
    definitions.extend(native::definitions());
    definitions
}

fn direct_spec(name: &str) -> Option<&'static catalog::Spec> {
    catalog::direct_spec(if name == "session_create" {
        catalog::DIRECTORY
    } else {
        name
    })
}

fn direct_name(spec: &catalog::Spec) -> &'static str {
    if spec.tool.name == catalog::DIRECTORY {
        "session_create"
    } else {
        spec.tool.name
    }
}

fn control_schema(spec: &catalog::Spec) -> JsonValue {
    if !spec.tool.mutation {
        return spec.schema.clone();
    }
    let JsonValue::Object(mut schema) = spec.schema.clone() else {
        return spec.schema.clone();
    };
    let Some(JsonValue::Object(properties)) = schema.get_mut(&"properties".into()) else {
        return spec.schema.clone();
    };
    properties.insert(
        "requestID".into(),
        ObjectEncoder::new()
            .field("type", "string")
            .field("minLength", &1.0)
            .field("maxLength", &256.0)
            .finish(),
    );
    match schema.get_mut(&"required".into()) {
        Some(JsonValue::Array(required)) => required.push(JsonValue::String("requestID".into())),
        Some(_) => {}
        None => {
            schema.insert(
                "required".into(),
                JsonValue::Array(vec![JsonValue::String("requestID".into())]),
            );
        }
    }
    JsonValue::Object(schema)
}

fn control_input(spec: &catalog::Spec, input: &JsonValue) -> JsonValue {
    if !spec.tool.mutation {
        return input.clone();
    }
    let JsonValue::Object(mut input) = input.clone() else {
        return input.clone();
    };
    input.remove(&"requestID".into());
    JsonValue::Object(input)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connector::mcp::json::{get, object, string};

    #[test]
    fn a_direct_only_location_tool_keeps_its_location_scope_when_the_relay_gains_a_role() {
        for name in ["vcs_status", "vcs_branch", "vcs_diff"] {
            assert!(
                catalog::direct_spec(name).unwrap().scope == catalog::Scope::Location,
                "{name}"
            );
        }
    }
    use std::collections::BTreeSet;

    #[test]
    fn autonomy_discovery_matches_the_authorized_domain_in_both_catalogs() {
        let direct = definitions()
            .into_iter()
            .find(|tool| tool.name.as_str() == Some("session_autonomy_set"))
            .unwrap();
        let relay = catalog::spec("session_autonomy_set").unwrap();
        assert_eq!(direct.description.as_str(), Some(relay.description));
        for schema in [&direct.input_schema, &relay.schema] {
            let encoded = ycoding_core::ycoding_schema::stringify_json(schema);
            for option in [
                "permissions",
                "guardrails",
                "answers",
                "manual",
                "approve_for_me",
                "auto",
                "defer",
                "execution",
                "sandboxed",
                "full_access",
            ] {
                assert!(
                    encoded.contains(&format!("\"{option}\"")),
                    "missing option {option}: {encoded}"
                );
                assert!(
                    relay.description.contains(option),
                    "missing guidance for {option}"
                );
            }
            assert!(!encoded.contains("sleep"));
        }
        assert!(!relay.description.contains("sleep"));
        assert!(relay.description.contains("only what the user authorized"));
        assert!(
            matches!(get(&direct.input_schema,"required"), Some(JsonValue::Array(names)) if names.contains(&string("requestID")))
        );
        assert!(!ycoding_core::ycoding_schema::stringify_json(&relay.schema).contains("requestID"));
    }

    #[test]
    fn direct_catalog_keeps_machine_status_controls() {
        let names = definitions()
            .into_iter()
            .map(|definition| definition.name)
            .collect::<BTreeSet<_>>();
        assert!(names.contains(&LosslessString::from("session_status")));
        assert!(direct_spec("session_status").is_some());
        assert!(names.contains(&LosslessString::from("monitoring_get")));
        let monitoring = direct_spec("monitoring_get").unwrap();
        assert_eq!(monitoring.tool.operation, Some("monitoring.get"));
        assert!(!monitoring.tool.mutation);
        assert!(catalog::spec("monitoring_get").is_none());
    }

    #[test]
    fn direct_catalog_keeps_admission_aware_session_controls() {
        let names = definitions()
            .into_iter()
            .map(|definition| definition.name)
            .collect::<BTreeSet<_>>();
        for allowed in [
            "session_list",
            "session_get",
            "session_prompt",
            "session_interrupt",
            "session_create",
        ] {
            assert!(
                names.contains(&LosslessString::from(allowed)),
                "missing {allowed}"
            );
        }
    }

    #[test]
    fn mutating_controls_require_an_independent_application_id() {
        let spec = catalog::spec("session_interrupt").unwrap();
        let schema = control_schema(spec);
        let JsonValue::Array(required) = get(&schema, "required").unwrap() else {
            panic!("missing required control fields")
        };
        assert!(required.contains(&string("requestID")));
        assert_eq!(application_id(spec.tool.name, &object([]), "7"), Err(()));
        assert_eq!(
            application_id(
                spec.tool.name,
                &object([("requestID", string("application-one"))]),
                "7",
            ),
            Ok("application-one".into())
        );
    }

    #[test]
    fn direct_catalog_exposes_mirrored_cli_tools_absent_from_browser_relay() {
        let mirrored = [
            "session_wait",
            "session_message",
            "session_outstanding",
            "session_context",
            "session_file_change_list",
            "session_captured_inputs",
            "project_list",
            "project_inventory",
            "session_fork",
            "session_move",
            "session_pending_remove",
            "session_todo_update",
            "session_revert_stage",
            "session_revert_clear",
            "session_revert_commit",
            "decision_list",
            "session_question_list",
            "session_question_reply",
            "session_question_reject",
            "session_permission_reject",
            "session_guardrail_request_cancel",
            "session_guardrail_request_retry",
            "session_subagent_launch",
            "session_subagent_message",
            "session_subagent_resume",
            "session_subagent_switch_model",
        ];
        let direct_names = definitions()
            .into_iter()
            .map(|definition| definition.name)
            .collect::<BTreeSet<_>>();
        let relay_names = catalog::tools()
            .iter()
            .map(|tool| tool.name)
            .collect::<BTreeSet<_>>();

        for name in mirrored {
            assert!(
                direct_names.contains(&LosslessString::from(name)),
                "missing direct tool {name}"
            );
            assert!(direct_spec(name).is_some(), "missing direct spec {name}");
            assert!(
                !relay_names.contains(name),
                "browser relay must not expose direct-only tool {name}"
            );
            assert!(
                catalog::spec(name).is_none(),
                "browser relay spec must not expose direct-only tool {name}"
            );
        }

        for spec in catalog::direct_specs() {
            let schema = control_schema(spec);
            let required = match get(&schema, "required") {
                Some(JsonValue::Array(items)) => items.clone(),
                _ => Vec::new(),
            };
            if spec.tool.mutation {
                assert!(
                    required.contains(&string("requestID")),
                    "mutating direct tool {} must require requestID",
                    spec.tool.name
                );
                assert_eq!(
                    application_id(spec.tool.name, &object([]), "wire-1"),
                    Err(()),
                    "mutating direct tool {} must reject missing requestID",
                    spec.tool.name
                );
            } else {
                assert!(
                    !required.contains(&string("requestID")),
                    "read-only direct tool {} must not require requestID",
                    spec.tool.name
                );
                assert_eq!(
                    application_id(spec.tool.name, &object([]), "wire-1"),
                    Ok("wire-1".into()),
                    "read-only direct tool {} must use wire id",
                    spec.tool.name
                );
            }
        }
    }

    #[test]
    fn mirrored_cli_direct_tools_validate_identifier_prefixes() {
        let session = string("ses_direct_validation");
        let valid_cases = [
            (
                "session_message",
                object([
                    ("sessionID", session.clone()),
                    (
                        "input",
                        object([("params", object([("messageID", string("msg_one"))]))]),
                    ),
                ]),
            ),
            (
                "session_question_reply",
                object([
                    ("sessionID", session.clone()),
                    (
                        "input",
                        object([
                            ("params", object([("requestID", string("que_one"))])),
                            (
                                "payload",
                                object([(
                                    "answers",
                                    JsonValue::Array(vec![JsonValue::Array(vec![string("yes")])]),
                                )]),
                            ),
                        ]),
                    ),
                ]),
            ),
            (
                "session_question_reject",
                object([
                    ("sessionID", session.clone()),
                    (
                        "input",
                        object([("params", object([("requestID", string("que_one"))]))]),
                    ),
                ]),
            ),
            (
                "session_permission_reject",
                object([
                    ("sessionID", session.clone()),
                    (
                        "input",
                        object([("params", object([("requestID", string("per_one"))]))]),
                    ),
                ]),
            ),
            (
                "session_guardrail_request_cancel",
                object([
                    ("sessionID", session.clone()),
                    (
                        "input",
                        object([("params", object([("requestID", string("grq_one"))]))]),
                    ),
                ]),
            ),
            (
                "session_guardrail_request_retry",
                object([
                    ("sessionID", session.clone()),
                    (
                        "input",
                        object([("params", object([("requestID", string("grq_one"))]))]),
                    ),
                ]),
            ),
            (
                "session_pending_remove",
                object([
                    ("sessionID", session.clone()),
                    (
                        "input",
                        object([("params", object([("messageID", string("msg_one"))]))]),
                    ),
                ]),
            ),
            ("session_fork", object([("sessionID", session.clone())])),
            (
                "session_fork",
                object([
                    ("sessionID", session.clone()),
                    (
                        "input",
                        object([("payload", object([("messageID", string("msg_one"))]))]),
                    ),
                ]),
            ),
            (
                "session_move",
                object([
                    ("sessionID", session.clone()),
                    (
                        "input",
                        object([(
                            "payload",
                            object([
                                ("directory", string("/tmp/project")),
                                ("workspaceID", string("wrk_one")),
                            ]),
                        )]),
                    ),
                ]),
            ),
            (
                "session_subagent_resume",
                object([
                    ("sessionID", session.clone()),
                    (
                        "input",
                        object([("params", object([("childID", string("ses_child_one"))]))]),
                    ),
                ]),
            ),
            (
                "session_subagent_launch",
                object([
                    ("sessionID", session.clone()),
                    (
                        "input",
                        object([(
                            "payload",
                            object([
                                ("parentAssistantMessageID", string("msg_parent_1")),
                                ("toolCallID", string("call_1")),
                                ("agent", string("general")),
                                ("description", string("Check repo")),
                                ("prompt", string("Inspect tests")),
                            ]),
                        )]),
                    ),
                ]),
            ),
        ];
        for (name, input) in valid_cases {
            let spec = direct_spec(name).unwrap_or_else(|| panic!("missing spec {name}"));
            assert!(
                call::validate_direct(spec, &input).is_ok(),
                "{name} rejected valid input"
            );
        }

        let invalid_cases = [
            (
                "session_message",
                object([
                    ("sessionID", session.clone()),
                    (
                        "input",
                        object([("params", object([("messageID", string("bad_one"))]))]),
                    ),
                ]),
            ),
            (
                "session_question_reply",
                object([
                    ("sessionID", session.clone()),
                    (
                        "input",
                        object([
                            ("params", object([("requestID", string("qst_one"))])),
                            (
                                "payload",
                                object([(
                                    "answers",
                                    JsonValue::Array(vec![JsonValue::Array(vec![string("yes")])]),
                                )]),
                            ),
                        ]),
                    ),
                ]),
            ),
            (
                "session_question_reject",
                object([
                    ("sessionID", session.clone()),
                    (
                        "input",
                        object([("params", object([("requestID", string("bad_one"))]))]),
                    ),
                ]),
            ),
            (
                "session_permission_reject",
                object([
                    ("sessionID", session.clone()),
                    (
                        "input",
                        object([("params", object([("requestID", string("bad_one"))]))]),
                    ),
                ]),
            ),
            (
                "session_guardrail_request_cancel",
                object([
                    ("sessionID", session.clone()),
                    (
                        "input",
                        object([("params", object([("requestID", string("bad_one"))]))]),
                    ),
                ]),
            ),
            (
                "session_guardrail_request_retry",
                object([
                    ("sessionID", session.clone()),
                    (
                        "input",
                        object([("params", object([("requestID", string("bad_one"))]))]),
                    ),
                ]),
            ),
            (
                "session_pending_remove",
                object([
                    ("sessionID", session.clone()),
                    (
                        "input",
                        object([("params", object([("messageID", string("bad_one"))]))]),
                    ),
                ]),
            ),
            (
                "session_fork",
                object([
                    ("sessionID", session.clone()),
                    (
                        "input",
                        object([("payload", object([("messageID", string("bad_one"))]))]),
                    ),
                ]),
            ),
            (
                "session_move",
                object([
                    ("sessionID", session.clone()),
                    (
                        "input",
                        object([("payload", object([("directory", string("   "))]))]),
                    ),
                ]),
            ),
            (
                "session_move",
                object([
                    ("sessionID", session.clone()),
                    (
                        "input",
                        object([(
                            "payload",
                            object([
                                ("directory", string("/tmp/project")),
                                ("workspaceID", string("bad_one")),
                            ]),
                        )]),
                    ),
                ]),
            ),
            (
                "session_subagent_resume",
                object([
                    ("sessionID", session.clone()),
                    (
                        "input",
                        object([("params", object([("childID", string("bad_child"))]))]),
                    ),
                ]),
            ),
            (
                "session_subagent_launch",
                object([
                    ("sessionID", session.clone()),
                    (
                        "input",
                        object([(
                            "payload",
                            object([
                                ("parentAssistantMessageID", string("bad_msg")),
                                ("toolCallID", string("call_1")),
                                ("agent", string("general")),
                                ("description", string("Check repo")),
                                ("prompt", string("Inspect tests")),
                            ]),
                        )]),
                    ),
                ]),
            ),
        ];
        for (name, input) in invalid_cases {
            let spec = direct_spec(name).unwrap_or_else(|| panic!("missing spec {name}"));
            assert!(
                call::validate_direct(spec, &input).is_err(),
                "{name} accepted invalid input"
            );
        }
    }

    #[test]
    fn direct_catalog_exposes_dots_and_config_parity_without_local_consent_mutations() {
        let direct_names = definitions()
            .into_iter()
            .map(|definition| definition.name)
            .collect::<BTreeSet<_>>();
        let relay_names = catalog::tools()
            .iter()
            .map(|tool| tool.name)
            .collect::<BTreeSet<_>>();
        for expected in [
            "dots_get",
            "dots_threads",
            "dots_thread_read",
            "dots_thread_send",
            "dots_thread_interrupt",
            "dots_thread_requests",
            "dots_thread_respond",
            "dots_task_updates",
            "dots_resume",
            "mcp_configure",
            "provider_configure",
            "credential_activate",
            "credential_refresh",
            "credential_remove",
            "credential_update",
            "integration_connect_key",
            "integration_oauth_connect",
            "integration_oauth_status",
            "integration_oauth_complete",
            "integration_oauth_cancel",
        ] {
            assert!(
                direct_names.contains(&LosslessString::from(expected)),
                "missing direct tool {expected}"
            );
            assert!(
                direct_spec(expected).is_some(),
                "missing direct spec {expected}"
            );
            assert!(
                !relay_names.contains(expected),
                "browser relay must not expose direct-only tool {expected}"
            );
        }
        assert!(
            catalog::direct_specs()
                .iter()
                .chain(catalog::specs())
                .all(|spec| spec.tool.operation != Some("coordination.memberExecution"))
        );
        for excluded in [
            "dots_allow",
            "dots_set",
            "dots_attach",
            "dots_detach",
            "dots_remove",
        ] {
            assert!(
                !direct_names.contains(&LosslessString::from(excluded)),
                "local-only consent operation {excluded} must stay excluded"
            );
        }
    }

    #[test]
    fn direct_catalog_emits_standard_mcp_annotations() {
        let JsonValue::Array(tools) = catalog(definitions()) else {
            panic!("direct catalog must return a JSON array");
        };
        assert!(!tools.is_empty());
        for tool in &tools {
            let name = get(tool, "name")
                .and_then(|value| match value {
                    JsonValue::String(name) => name.as_str(),
                    _ => None,
                })
                .expect("tool name");
            let annotations = get(tool, "annotations")
                .unwrap_or_else(|| panic!("tool {name} missing annotations"));
            assert_eq!(
                get(annotations, "openWorldHint"),
                Some(&JsonValue::Bool(false)),
                "tool {name} must set openWorldHint=false"
            );
            let expected_read_only = if native::matches(name) {
                false
            } else {
                direct_spec(name).is_some_and(|spec| !spec.tool.mutation)
            };
            assert_eq!(
                get(annotations, "readOnlyHint"),
                Some(&JsonValue::Bool(expected_read_only)),
                "tool {name} readOnlyHint mismatch"
            );
            assert!(
                matches!(
                    get(annotations, "destructiveHint"),
                    Some(JsonValue::Bool(_))
                ),
                "tool {name} missing destructiveHint"
            );
            assert!(
                matches!(get(annotations, "idempotentHint"), Some(JsonValue::Bool(_))),
                "tool {name} missing idempotentHint"
            );
        }
    }

    #[test]
    fn direct_validation_allows_location_parameter() {
        let spec = direct_spec("fs_list").expect("fs_list direct spec");
        let input = object([
            ("directory", string("/tmp")),
            (
                "input",
                object([(
                    "query",
                    object([("location", object([("directory", string("/tmp"))]))]),
                )]),
            ),
        ]);
        assert!(
            call::validate_direct(spec, &input).is_ok(),
            "direct MCP should allow location query parameter"
        );
    }
}
