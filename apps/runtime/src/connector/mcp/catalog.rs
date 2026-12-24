use super::json::{object, string};
use std::sync::LazyLock;
use ycoding_core::ycoding_schema::JsonValue;
use ycoding_protocol::{OPERATIONS, domain_json, v5};

pub struct Tool {
    pub name: &'static str,
    pub operation: Option<&'static str>,
    pub mutation: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Rule {
    Prefix(&'static str, usize),
    Session,
    Shell,
    Nonblank,
    Required,
    Absent,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    Session,
    Form,
    OptionalSession,
    Workspace,
    Location,
    Machine,
    Global,
}

pub(super) struct Spec {
    pub tool: Tool,
    pub description: &'static str,
    pub rules: &'static [(&'static str, Rule)],
    pub scope: Scope,
    pub descriptor: Option<&'static v5::OperationDescriptor>,
    pub schema: JsonValue,
}

pub(super) const DIRECTORY: &str = "session_create_in_directory";
const MESSAGE: Rule = Rule::Prefix("msg_", 128);

type Row = (
    &'static str,
    Option<&'static str>,
    &'static str,
    &'static [(&'static str, Rule)],
);

const ROWS: &[Row] = &[
    (
        "provider_auth_list",
        Some("provider.auth.list"),
        "List provider connection methods for a Session or advertised workspace target.",
        &[],
    ),
    (
        "provider_auth_key",
        Some("provider.auth.key"),
        "Store a provider API key for the target's Location. Send only a key the user supplied.",
        &[
            ("payload.label", Rule::Nonblank),
            ("payload.key", Rule::Nonblank),
        ],
    ),
    (
        "provider_auth_begin",
        Some("provider.auth.begin"),
        "Begin a provider connection attempt for the target and return its next step.",
        &[("payload.label", Rule::Nonblank)],
    ),
    (
        "provider_auth_status",
        Some("provider.auth.status"),
        "Read the state of a provider connection attempt.",
        &[("payload.attemptID", Rule::Prefix("con_", 128))],
    ),
    (
        "provider_auth_complete",
        Some("provider.auth.complete"),
        "Complete a provider connection attempt with the authorization code the user obtained.",
        &[
            ("payload.attemptID", Rule::Prefix("con_", 128)),
            ("payload.code", Rule::Nonblank),
        ],
    ),
    (
        "provider_auth_cancel",
        Some("provider.auth.cancel"),
        "Cancel a pending provider connection attempt.",
        &[("payload.attemptID", Rule::Prefix("con_", 128))],
    ),
    (
        "workspace_list",
        Some("workspace.list"),
        "List the recorded workspaces on this machine.",
        &[],
    ),
    (
        "session_list",
        Some("session.list"),
        "Page through the backend's Sessions. Pass the returned cursor to continue.",
        &[],
    ),
    (
        "session_active",
        Some("session.active"),
        "List the backend's active Sessions.",
        &[],
    ),
    (
        "session_get",
        Some("session.get"),
        "Read one Session's record.",
        &[],
    ),
    (
        "session_messages",
        Some("session.messages"),
        "Read a Session's projected messages.",
        &[],
    ),
    (
        "session_captured_changes_list",
        Some("session.capturedChanges.list"),
        "Page through a Session's captured file changes.",
        &[],
    ),
    (
        "session_compaction_list",
        Some("session.compaction.list"),
        "List a Session's compaction checkpoints.",
        &[],
    ),
    (
        "session_compact",
        Some("session.compact"),
        "Compact a Session's context.",
        &[("payload.id", Rule::Prefix("cmp_", 128))],
    ),
    (
        "session_snapshot",
        Some("session.snapshot"),
        "Read a Session snapshot with its newest messages. Pass before to page older history.",
        &[],
    ),
    (
        "session_pending_list",
        Some("session.pending.list"),
        "List a Session's admitted inputs that have not been promoted yet.",
        &[],
    ),
    (
        "session_attachment_read",
        Some("session.attachment.read"),
        "Read one Session attachment by digest; its bytes return as base64.",
        &[],
    ),
    (
        "session_todo_list",
        Some("session.todo.list"),
        "Read a Session's todo list.",
        &[],
    ),
    (
        "session_subagent_list",
        Some("session.subagent.list"),
        "Page through a Session's subagents.",
        &[],
    ),
    (
        "session_pin",
        Some("session.pin"),
        "Pin a managed child Session.",
        &[],
    ),
    (
        "session_unpin",
        Some("session.unpin"),
        "Unpin a managed child Session.",
        &[],
    ),
    (
        "session_subagent_cancel",
        Some("session.subagent.cancel"),
        "Cancel a running subagent of a Session.",
        &[("params.childID", Rule::Session)],
    ),
    (
        "session_subagent_answer",
        Some("session.subagent.answer"),
        "Answer a subagent's pending question. Send only an answer the user authorized.",
        &[
            ("params.childID", Rule::Session),
            ("params.questionID", Rule::Prefix("qst_", 128)),
        ],
    ),
    (
        "session_team_economics",
        Some("session.team.economics"),
        "Read cost and token economics for a root Session and listed children.",
        &[],
    ),
    (
        "session_team_shell_list",
        Some("session.team.shell.list"),
        "List shells of a Session family.",
        &[],
    ),
    (
        "session_team_shell_kill",
        Some("session.team.shell.kill"),
        "Kill a running shell of a Session family.",
        &[("payload.shellID", Rule::Shell)],
    ),
    (
        "session_side_chat_list",
        Some("session.side-chat.list"),
        "List a Session's side chats.",
        &[],
    ),
    (
        "session_side_chat_create",
        Some("session.side-chat.create"),
        "Create a side chat for a Session with a client-generated Session ID.",
        &[("payload.id", Rule::Session)],
    ),
    (
        "session_family_activity",
        Some("session.family.activity"),
        "Read current activity for a root Session and listed children.",
        &[],
    ),
    (
        "session_log",
        Some("session.log"),
        "Read a Session's durable event log from an optional cursor to its current end.",
        &[("query.follow", Rule::Absent)],
    ),
    (
        "session_prompt",
        Some("session.prompt"),
        "Send a prompt to a Session. Use a fresh message ID; reuse it only to retry the same prompt in the same Session.",
        &[("payload.id", Rule::Required), ("payload.id", MESSAGE)],
    ),
    (
        "session_interrupt",
        Some("session.interrupt"),
        "Interrupt a Session's execution and wait until it is idle.",
        &[],
    ),
    (
        "session_prediction",
        Some("session.prediction"),
        "Predict the user's next prompt for a Session.",
        &[],
    ),
    (
        "session_prompt_generate",
        Some("session.promptGenerate"),
        "Draft a prompt for a Session from an intent.",
        &[("payload.intent", Rule::Nonblank)],
    ),
    (
        "session_permission_list",
        Some("session.permission.list"),
        "List a Session family's pending permission requests.",
        &[],
    ),
    (
        "session_permission_reply",
        Some("session.permission.reply"),
        "Answer a pending permission request: once approves it, always persists the approval, reject refuses. Send only the decision the user authorized.",
        &[("params.requestID", Rule::Prefix("per_", 128))],
    ),
    (
        "session_guardrail_status",
        Some("session.guardrail.status"),
        "Read a Session's guardrail review status.",
        &[],
    ),
    (
        "session_guardrail_request_list",
        Some("session.guardrail.request.list"),
        "List a Session family's pending guardrail reviews.",
        &[],
    ),
    (
        "session_guardrail_reply",
        Some("session.guardrail.request.reply"),
        "Answer a pending guardrail review: once approves this action, always persists a directory-scoped approval, reject refuses. Send only the decision the user authorized.",
        &[("params.requestID", Rule::Prefix("grq_", 128))],
    ),
    (
        "session_review_list",
        Some("session.review.list"),
        "List the open review items of a Session's family, including deferred ones.",
        &[],
    ),
    (
        "session_review_decide",
        Some("session.review.decide"),
        "Decide an open review item. Send only the decision the user authorized.",
        &[("params.itemID", Rule::Prefix("rvw_", 128))],
    ),
    (
        "session_form_list",
        Some("session.form.list"),
        "List a Session's pending forms and questions.",
        &[],
    ),
    (
        "session_form_reply",
        Some("session.form.reply"),
        "Answer a pending form or question. Send only an answer the user authorized.",
        &[("params.formID", Rule::Prefix("frm_", 64))],
    ),
    (
        "session_form_cancel",
        Some("session.form.cancel"),
        "Cancel a pending form or question.",
        &[("params.formID", Rule::Prefix("frm_", 64))],
    ),
    (
        "session_shell_output",
        Some("shell.output"),
        "Read a page of a Session shell's output. Pass the returned cursor to continue.",
        &[("params.id", Rule::Shell)],
    ),
    (
        "session_autonomy_get",
        Some("session.autonomy.get"),
        "Read a Session's autonomy settings.",
        &[],
    ),
    (
        "session_autonomy_set",
        Some("session.autonomy.set"),
        "Change a Session's autonomy. In input.payload set any nonempty subset of permissions, guardrails and answers independently to manual, approve_for_me or auto. Send defer (boolean) or execution (sandboxed or full_access) separately, one setting per call. Use session_goal_set or session_goal_stop for goals. These settings can grant standing authority; send only what the user authorized.",
        &[],
    ),
    (
        "session_goal_set",
        Some("session.autonomy.set"),
        "Submit goal text and an optional no-progress budget. Supply the next goalRequest.generation from session_autonomy_get for safe retries. Follow session.autonomy.updated for generation and the resulting goal.",
        &[],
    ),
    (
        "session_goal_stop",
        Some("session.autonomy.set"),
        "Stop a Session's goal. Supply the observed autonomy revision as input.expectedRevision to reject a stale stop.",
        &[],
    ),
    (
        "session_create",
        Some("session.create"),
        "Create a root Session in a recorded workspace from workspace_list. Supply a client-generated Session ID and retry an uncertain create with the same ID and workspace.",
        &[
            ("payload.id", Rule::Required),
            ("payload.id", Rule::Session),
            ("payload.parentID", Rule::Absent),
        ],
    ),
    (
        "session_status",
        Some("session.status"),
        "Read which root Sessions are running, need attention, failed, or were lost.",
        &[],
    ),
    (
        "session_catalog",
        Some("catalog.get"),
        "List the agents, models, commands, skills, references and resources available to a Session.",
        &[],
    ),
    (
        "workspace_catalog",
        Some("catalog.get"),
        "List the agents, models, commands, skills, references and resources available in a workspace.",
        &[],
    ),
    (
        "session_file_find",
        Some("fs.find"),
        "Find files by name at a Session's Location.",
        &[],
    ),
    (
        "workspace_file_find",
        Some("fs.find"),
        "Find files by name in a workspace.",
        &[],
    ),
    (
        "session_switch_model",
        Some("session.switchModel"),
        "Switch a Session's model.",
        &[],
    ),
    (
        "session_switch_agent",
        Some("session.switchAgent"),
        "Switch a Session's agent.",
        &[],
    ),
    (
        "session_command",
        Some("session.command"),
        "Run a slash command in a Session.",
        &[("payload.id", MESSAGE)],
    ),
    (
        "session_skill",
        Some("session.skill"),
        "Load a skill into a Session.",
        &[("payload.id", MESSAGE), ("payload.skill", Rule::Nonblank)],
    ),
    (
        "usage_providers",
        Some("providerUsage.list"),
        "Read provider quota and usage status. Pass refresh to re-read it from the providers.",
        &[],
    ),
    (
        "usage_summary",
        Some("usage.get"),
        "Read the backend's usage summary.",
        &[],
    ),
    (
        "usage_report",
        Some("usage.report"),
        "Read a backend usage report grouped by the chosen dimension.",
        &[],
    ),
    (
        "session_usage_report",
        Some("session.usageReport"),
        "Read a usage report for one Session grouped by the chosen dimension: its own requests by default, or with its descendants for scope subtree and the prompt and task groups.",
        &[],
    ),
    (
        "session_prompt_costs",
        Some("session.promptCosts"),
        "Read the cost of prompts of a Session by prompt message ID.",
        &[],
    ),
    (
        "session_task_costs",
        Some("session.taskCosts"),
        "Read the cost of task Sessions of a Session's tree by Session ID.",
        &[],
    ),
    (
        "usage_forecast",
        Some("providerUsage.forecast"),
        "Read a usage forecast: localScope backend takes no sessionID; location takes the sessionID whose Location it covers.",
        &[],
    ),
    (
        "incident_report",
        Some("incident.report"),
        "Read the backend's model incident report grouped by model or agent.",
        &[],
    ),
    (
        "incident_recent",
        Some("incident.recent"),
        "Read recent incidents of one model.",
        &[],
    ),
    (
        "incident_guidance",
        Some("incident.guidance.get"),
        "Read the guardrail guidance derived for a model at a Session's Location.",
        &[],
    ),
    (
        "incident_guidance_clear",
        Some("incident.guidance.clear"),
        "Clear the guardrail guidance for a model at a Session's Location.",
        &[],
    ),
    (
        "machine_keep_awake_get",
        Some("keepAwake.get"),
        "Read whether this machine is held awake for running Sessions.",
        &[],
    ),
    (
        "machine_keep_awake_set",
        Some("keepAwake.set"),
        "Turn this machine's keep-awake preference on or off.",
        &[],
    ),
    (
        DIRECTORY,
        None,
        "Create a root Session in an existing directory strictly below the machine owner's home directory. Supply a client-generated Session ID and retry an uncertain create with the same ID and directory.",
        &[],
    ),
];

const DIRECT_ROWS: &[Row] = &[
    (
        "session_pending_steer",
        Some("session.pending.steer"),
        "Promote a pending Session input as the next steer.",
        &[("params.messageID", MESSAGE)],
    ),
    (
        "session_pending_remove",
        Some("session.pending.remove"),
        "Remove a pending admitted input from a Session before it is promoted.",
        &[("params.messageID", MESSAGE)],
    ),
    (
        "session_wait",
        Some("session.wait"),
        "Blocking wait until a Session becomes idle (use only when push event delivery via events_subscribe is unavailable).",
        &[],
    ),
    (
        "session_message",
        Some("session.message"),
        "Read one projected message of a Session by message ID.",
        &[("params.messageID", MESSAGE)],
    ),
    (
        "session_outstanding",
        Some("session.outstanding"),
        "Read which Sessions have running, waiting, failed, or lost work.",
        &[],
    ),
    (
        "session_context",
        Some("session.context"),
        "Read the messages currently retained in a Session's model context.",
        &[],
    ),
    (
        "session_file_change_list",
        Some("session.fileChange.list"),
        "List file changes recorded for a Session.",
        &[],
    ),
    (
        "session_captured_inputs",
        Some("session.capturedInputs"),
        "Page through a Session's captured inputs and tool change records.",
        &[],
    ),
    (
        "project_list",
        Some("project.list"),
        "List the recorded projects on this machine.",
        &[],
    ),
    (
        "project_inventory",
        Some("project.inventory"),
        "Page through the machine's project and directory inventory.",
        &[],
    ),
    (
        "session_fork",
        Some("session.fork"),
        "Fork a Session from its current state or an optional message boundary.",
        &[("payload.messageID", MESSAGE)],
    ),
    (
        "session_move",
        Some("session.move"),
        "Move a root Session to an existing destination directory.",
        &[
            ("payload.directory", Rule::Nonblank),
            ("payload.workspaceID", Rule::Prefix("wrk", 128)),
        ],
    ),
    (
        "session_todo_update",
        Some("session.todo.update"),
        "Replace a Session's todo list.",
        &[],
    ),
    (
        "session_revert_stage",
        Some("session.revert.stage"),
        "Stage a Session revert to a retained message boundary while idle.",
        &[("payload.messageID", MESSAGE)],
    ),
    (
        "session_revert_clear",
        Some("session.revert.clear"),
        "Clear a Session's staged revert while idle.",
        &[],
    ),
    (
        "session_revert_commit",
        Some("session.revert.commit"),
        "Commit a Session's staged revert while idle.",
        &[],
    ),
    (
        "decision_list",
        Some("decision.list"),
        "List pending permissions, guardrails, questions, forms, and open reviews across active Sessions.",
        &[],
    ),
    (
        "session_question_list",
        Some("session.question.list"),
        "List pending questions for a Session.",
        &[],
    ),
    (
        "session_question_reply",
        Some("session.question.reply"),
        "Answer a pending Session question. Send only an answer the user authorized.",
        &[("params.requestID", Rule::Prefix("que_", 128))],
    ),
    (
        "session_question_reject",
        Some("session.question.reject"),
        "Reject a pending Session question. Send only a rejection the user authorized.",
        &[("params.requestID", Rule::Prefix("que_", 128))],
    ),
    (
        "session_permission_reject",
        Some("session.permission.reject"),
        "Reject a pending permission request with an optional message. Send only a rejection the user authorized.",
        &[("params.requestID", Rule::Prefix("per_", 128))],
    ),
    (
        "session_guardrail_request_cancel",
        Some("session.guardrail.request.cancel"),
        "Cancel a pending guardrail review request.",
        &[("params.requestID", Rule::Prefix("grq_", 128))],
    ),
    (
        "session_guardrail_request_retry",
        Some("session.guardrail.request.retry"),
        "Retry a pending guardrail review request.",
        &[("params.requestID", Rule::Prefix("grq_", 128))],
    ),
    (
        "session_subagent_launch",
        Some("session.subagent.launch"),
        "Launch a managed subagent for a parent Session.",
        &[
            ("payload.parentAssistantMessageID", MESSAGE),
            ("payload.toolCallID", Rule::Nonblank),
            ("payload.agent", Rule::Nonblank),
            ("payload.description", Rule::Nonblank),
            ("payload.prompt", Rule::Nonblank),
        ],
    ),
    (
        "session_subagent_message",
        Some("session.subagent.message"),
        "Send a queued or steering message to a managed child subagent.",
        &[
            ("params.childID", Rule::Session),
            ("payload.messageID", MESSAGE),
            ("payload.text", Rule::Nonblank),
        ],
    ),
    (
        "session_subagent_resume",
        Some("session.subagent.resume"),
        "Resume a paused or stopped managed child subagent.",
        &[("params.childID", Rule::Session)],
    ),
    (
        "session_subagent_switch_model",
        Some("session.subagent.switchModel"),
        "Switch the model of a managed child subagent.",
        &[("params.childID", Rule::Session)],
    ),
    (
        "health_get",
        Some("health.get"),
        "Read the local YCoding service health status.",
        &[],
    ),
    (
        "server_get",
        Some("server.get"),
        "Read local YCoding server identity and capabilities.",
        &[],
    ),
    (
        "location_get",
        Some("location.get"),
        "Read Location metadata for an existing absolute directory.",
        &[],
    ),
    (
        "agent_list",
        Some("agent.list"),
        "List agents available at an existing absolute directory.",
        &[],
    ),
    (
        "plugin_list",
        Some("plugin.list"),
        "List plugins loaded at an existing absolute directory.",
        &[],
    ),
    (
        "command_list",
        Some("command.list"),
        "List slash commands available at an existing absolute directory.",
        &[],
    ),
    (
        "skill_list",
        Some("skill.list"),
        "List skills available at an existing absolute directory.",
        &[],
    ),
    (
        "reference_list",
        Some("reference.list"),
        "List references available at an existing absolute directory.",
        &[],
    ),
    (
        "model_list",
        Some("model.list"),
        "List models available at an existing absolute directory.",
        &[],
    ),
    (
        "model_default",
        Some("model.default"),
        "Read the default model selection at an existing absolute directory.",
        &[],
    ),
    (
        "model_profile_limits",
        Some("model.profileLimits"),
        "Read provider profile limits for models at an existing absolute directory.",
        &[],
    ),
    (
        "generate_text",
        Some("generate.text"),
        "Generate text using the configured model at an existing absolute directory.",
        &[],
    ),
    (
        "provider_list",
        Some("provider.list"),
        "List providers configured at an existing absolute directory.",
        &[],
    ),
    (
        "provider_get",
        Some("provider.get"),
        "Read one provider configuration at an existing absolute directory.",
        &[],
    ),
    (
        "provider_integrations",
        Some("provider.integrations"),
        "List provider integrations at an existing absolute directory.",
        &[],
    ),
    (
        "provider_refresh",
        Some("provider.refresh"),
        "Refresh provider state at an existing absolute directory.",
        &[],
    ),
    (
        "provider_usage_get",
        Some("providerUsage.get"),
        "Read provider usage at an existing absolute directory.",
        &[],
    ),
    (
        "integration_list",
        Some("integration.list"),
        "List integrations at an existing absolute directory.",
        &[],
    ),
    (
        "integration_get",
        Some("integration.get"),
        "Read one integration at an existing absolute directory.",
        &[],
    ),
    (
        "integration_wellknown_add",
        Some("integration.wellknown.add"),
        "Add a well-known integration at an existing absolute directory.",
        &[],
    ),
    (
        "integration_command_connect",
        Some("integration.command.connect"),
        "Start a command-backed integration connection at an existing absolute directory.",
        &[],
    ),
    (
        "integration_command_status",
        Some("integration.command.status"),
        "Read command-backed integration connection status at an existing absolute directory.",
        &[],
    ),
    (
        "integration_command_cancel",
        Some("integration.command.cancel"),
        "Cancel a command-backed integration connection at an existing absolute directory.",
        &[],
    ),
    (
        "integration_account_skills_read",
        Some("integration.accountSkills.read"),
        "Read account integration skills at an existing absolute directory.",
        &[],
    ),
    (
        "mcp_list",
        Some("mcp.list"),
        "List configured MCP servers at an existing absolute directory.",
        &[],
    ),
    (
        "mcp_add",
        Some("mcp.add"),
        "Add an MCP server configuration at an existing absolute directory.",
        &[],
    ),
    (
        "mcp_remove",
        Some("mcp.remove"),
        "Remove an MCP server configuration at an existing absolute directory.",
        &[],
    ),
    (
        "mcp_connect",
        Some("mcp.connect"),
        "Connect an MCP server at an existing absolute directory.",
        &[],
    ),
    (
        "mcp_disconnect",
        Some("mcp.disconnect"),
        "Disconnect an MCP server at an existing absolute directory.",
        &[],
    ),
    (
        "mcp_resource_catalog",
        Some("mcp.resource.catalog"),
        "List MCP resources at an existing absolute directory.",
        &[],
    ),
    (
        "mcp_app_view",
        Some("mcp.app.view"),
        "Read an MCP app view for a Session.",
        &[],
    ),
    (
        "mcp_app_call",
        Some("mcp.app.call"),
        "Call an app-callable MCP tool on the owning server for a Session MCP app.",
        &[],
    ),
    (
        "mcp_app_resource",
        Some("mcp.app.resource"),
        "Read an MCP resource from the owning server for a Session MCP app.",
        &[],
    ),
    (
        "project_current",
        Some("project.current"),
        "Read the current project record for an existing absolute directory.",
        &[],
    ),
    (
        "project_directories",
        Some("project.directories"),
        "List directories associated with the project at an existing absolute directory.",
        &[],
    ),
    (
        "project_forget",
        Some("project.forget"),
        "Forget a recorded project entry on this machine.",
        &[],
    ),
    (
        "project_copy_create",
        Some("projectCopy.create"),
        "Create a managed worktree project copy at an existing absolute directory.",
        &[],
    ),
    (
        "project_copy_remove",
        Some("projectCopy.remove"),
        "Remove a managed worktree project copy at an existing absolute directory.",
        &[],
    ),
    (
        "project_copy_refresh",
        Some("projectCopy.refresh"),
        "Refresh managed worktree project copies at an existing absolute directory.",
        &[],
    ),
    (
        "fs_list",
        Some("fs.list"),
        "List directory entries at an existing absolute directory.",
        &[],
    ),
    (
        "fs_read",
        Some("fs.read"),
        "Read a file at an existing absolute directory; bytes return as base64.",
        &[],
    ),
    (
        "vcs_status",
        Some("vcs.status"),
        "Read VCS status for an existing absolute directory.",
        &[],
    ),
    (
        "vcs_branch",
        Some("vcs.branch"),
        "Read the current VCS branch for an existing absolute directory.",
        &[],
    ),
    (
        "vcs_diff",
        Some("vcs.diff"),
        "Read VCS diff for an existing absolute directory.",
        &[],
    ),
    (
        "config_diagnostics",
        Some("config.diagnostics"),
        "Read configuration diagnostics for an existing absolute directory.",
        &[],
    ),
    (
        "permission_request_list",
        Some("permission.request.list"),
        "List pending permission requests at an existing absolute directory.",
        &[],
    ),
    (
        "permission_saved_list",
        Some("permission.saved.list"),
        "List saved permission approvals at an existing absolute directory.",
        &[],
    ),
    (
        "question_request_list",
        Some("question.request.list"),
        "List pending questions at an existing absolute directory.",
        &[],
    ),
    (
        "form_request_list",
        Some("form.request.list"),
        "List pending forms at an existing absolute directory.",
        &[],
    ),
    (
        "session_completions",
        Some("session.completions"),
        "List recent Session completions across the machine.",
        &[],
    ),
    (
        "session_diagnostics",
        Some("session.diagnostics"),
        "Read runtime diagnostics for a Session.",
        &[],
    ),
    (
        "session_usage",
        Some("session.usage"),
        "Read token and cost usage for a Session's own requests, or with its descendants for scope subtree.",
        &[],
    ),
    (
        "session_skills",
        Some("session.skills"),
        "List skills active in a Session.",
        &[],
    ),
    (
        "session_resolve_skill_conflict",
        Some("session.resolveSkillConflict"),
        "Resolve a skill conflict in a Session.",
        &[],
    ),
    (
        "session_daybreak_set",
        Some("session.daybreak.set"),
        "Update a Session's daybreak setting.",
        &[],
    ),
    (
        "session_synthetic",
        Some("session.synthetic"),
        "Append a synthetic note record to a Session.",
        &[],
    ),
    (
        "session_shell",
        Some("session.shell"),
        "Run a shell command inside a Session under Session permissions and guardrails.",
        &[],
    ),
    (
        "session_generate",
        Some("session.generate"),
        "Generate text in the context of a Session.",
        &[],
    ),
    (
        "session_background",
        Some("session.background"),
        "Move an active Session run to the background.",
        &[],
    ),
    (
        "session_delete_message",
        Some("session.deleteMessage"),
        "Delete a message from a Session.",
        &[],
    ),
    (
        "session_instructions_list",
        Some("session.instructions.entry.list"),
        "List session instruction entries.",
        &[],
    ),
    (
        "session_instructions_put",
        Some("session.instructions.entry.put"),
        "Add or update a session instruction entry.",
        &[],
    ),
    (
        "session_instructions_remove",
        Some("session.instructions.entry.remove"),
        "Remove a session instruction entry.",
        &[],
    ),
    (
        "session_permission_get",
        Some("session.permission.get"),
        "Read one pending permission request for a Session.",
        &[("params.requestID", Rule::Prefix("per_", 128))],
    ),
    (
        "session_form_get",
        Some("session.form.get"),
        "Read one pending form for a Session.",
        &[("params.formID", Rule::Prefix("frm_", 64))],
    ),
    (
        "session_form_state",
        Some("session.form.state"),
        "Read form state for a Session.",
        &[("params.formID", Rule::Prefix("frm_", 64))],
    ),
    (
        "session_interaction_status",
        Some("session.interaction.status"),
        "Read browser interaction status for a Session.",
        &[],
    ),
    (
        "session_interaction_request",
        Some("session.interaction.request"),
        "Request browser interaction for a Session.",
        &[],
    ),
    (
        "session_interaction_preview",
        Some("session.interaction.preview"),
        "Read browser interaction preview for a Session.",
        &[],
    ),
    (
        "session_interaction_stop",
        Some("session.interaction.stop"),
        "Stop browser interaction for a Session.",
        &[],
    ),
    (
        "session_interaction_resume",
        Some("session.interaction.resume"),
        "Resume browser interaction for a Session.",
        &[],
    ),
    (
        "shell_list",
        Some("shell.list"),
        "List shells at an existing absolute directory.",
        &[],
    ),
    (
        "shell_create",
        Some("shell.create"),
        "Start a managed shell at an existing absolute directory.",
        &[],
    ),
    (
        "shell_get",
        Some("shell.get"),
        "Read one managed shell record at an existing absolute directory.",
        &[("params.id", Rule::Shell)],
    ),
    (
        "shell_timeout",
        Some("shell.timeout"),
        "Update the timeout of a managed shell at an existing absolute directory.",
        &[("params.id", Rule::Shell)],
    ),
    (
        "shell_remove",
        Some("shell.remove"),
        "Remove a managed shell at an existing absolute directory.",
        &[("params.id", Rule::Shell)],
    ),
    (
        "pty_list",
        Some("pty.list"),
        "List PTY terminals at an existing absolute directory.",
        &[],
    ),
    (
        "pty_create",
        Some("pty.create"),
        "Create a PTY terminal at an existing absolute directory.",
        &[],
    ),
    (
        "pty_get",
        Some("pty.get"),
        "Read a PTY terminal record at an existing absolute directory.",
        &[],
    ),
    (
        "pty_update",
        Some("pty.update"),
        "Update a PTY terminal at an existing absolute directory.",
        &[],
    ),
    (
        "pty_remove",
        Some("pty.remove"),
        "Remove a PTY terminal at an existing absolute directory.",
        &[],
    ),
    (
        "pty_control",
        Some("pty.control"),
        "Send a control action to a PTY terminal at an existing absolute directory.",
        &[],
    ),
    (
        "browser_status",
        Some("browser.status"),
        "Read paired browser status for a Session.",
        &[],
    ),
    (
        "browser_tabs",
        Some("browser.tabs"),
        "List paired browser tabs for a Session.",
        &[],
    ),
    (
        "browser_start",
        Some("browser.start"),
        "Start paired browser control for a Session.",
        &[],
    ),
    (
        "browser_observe",
        Some("browser.observe"),
        "Observe a paired browser tab for a Session.",
        &[],
    ),
    (
        "browser_open",
        Some("browser.open"),
        "Open a URL in a paired browser tab for a Session.",
        &[],
    ),
    (
        "browser_close",
        Some("browser.close"),
        "Close a paired browser tab for a Session.",
        &[],
    ),
    (
        "browser_release",
        Some("browser.release"),
        "Release a paired browser tab for a Session.",
        &[],
    ),
    (
        "browser_action",
        Some("browser.action"),
        "Run a paired browser action for a Session.",
        &[],
    ),
    (
        "browser_control",
        Some("browser.control"),
        "Update paired browser control mode for a Session.",
        &[],
    ),
    (
        "browser_stop",
        Some("browser.stop"),
        "Stop paired browser control for a Session.",
        &[],
    ),
    (
        "browser_forget",
        Some("browser.forget"),
        "Forget paired browser binding for a Session.",
        &[],
    ),
    (
        "isolated_browser_status",
        Some("isolatedBrowser.status"),
        "Read isolated browser status for a Session.",
        &[],
    ),
    (
        "isolated_browser_start",
        Some("isolatedBrowser.start"),
        "Start an isolated browser for a Session.",
        &[],
    ),
    (
        "isolated_browser_tabs",
        Some("isolatedBrowser.tabs"),
        "List isolated browser tabs for a Session.",
        &[],
    ),
    (
        "isolated_browser_observe",
        Some("isolatedBrowser.observe"),
        "Observe an isolated browser tab for a Session.",
        &[],
    ),
    (
        "isolated_browser_action",
        Some("isolatedBrowser.action"),
        "Run an isolated browser action for a Session.",
        &[],
    ),
    (
        "isolated_browser_control",
        Some("isolatedBrowser.control"),
        "Update isolated browser control mode for a Session.",
        &[],
    ),
    (
        "isolated_browser_stop",
        Some("isolatedBrowser.stop"),
        "Stop the isolated browser for a Session.",
        &[],
    ),
    (
        "usage_dashboard",
        Some("usage.dashboard"),
        "Read the backend usage dashboard summary.",
        &[],
    ),
    (
        "autonomy_defaults_get",
        Some("autonomyDefaults.get"),
        "Read default autonomy settings for new Sessions.",
        &[],
    ),
    (
        "autonomy_defaults_set",
        Some("autonomyDefaults.set"),
        "Update default autonomy settings for new Sessions. Send only what the user authorized.",
        &[],
    ),
    (
        "coordination_settings",
        Some("coordination.settings"),
        "Read project coordination settings.",
        &[],
    ),
    (
        "coordination_list",
        Some("coordination.list"),
        "List coordination groups on this machine.",
        &[],
    ),
    (
        "coordination_create",
        Some("coordination.create"),
        "Create a coordination group on this machine.",
        &[],
    ),
    (
        "coordination_get",
        Some("coordination.get"),
        "Read one coordination group.",
        &[],
    ),
    (
        "coordination_update",
        Some("coordination.update"),
        "Update a coordination group.",
        &[],
    ),
    (
        "coordination_recipients_get",
        Some("coordination.recipients.get"),
        "Read who a Project's notifications go to.",
        &[],
    ),
    (
        "coordination_recipients_set",
        Some("coordination.recipients.set"),
        "Change who a Project's notifications go to.",
        &[],
    ),
    (
        "coordination_delete",
        Some("coordination.delete"),
        "Delete a coordination group.",
        &[],
    ),
    (
        "coordination_attach",
        Some("coordination.attach"),
        "Attach a Session to a coordination group.",
        &[],
    ),
    (
        "coordination_detach",
        Some("coordination.detach"),
        "Detach a Session from a coordination group.",
        &[],
    ),
    (
        "coordination_board",
        Some("coordination.board"),
        "Read a coordination group's board.",
        &[],
    ),
    (
        "monitoring_get",
        Some("monitoring.get"),
        "Read live machine health and prepared diagnostic evidence. Regression comparisons are hypotheses, not causes.",
        &[],
    ),
    (
        "telemetry_list",
        Some("telemetry.list"),
        "List recorded local telemetry entries.",
        &[],
    ),
    (
        "telemetry_consent_get",
        Some("telemetry.consent.get"),
        "Read local telemetry consent setting.",
        &[],
    ),
    (
        "telemetry_consent_set",
        Some("telemetry.consent.set"),
        "Update local telemetry consent setting.",
        &[],
    ),
    (
        "telemetry_append",
        Some("telemetry.append"),
        "Append a local telemetry record.",
        &[],
    ),
    (
        "dots_get",
        Some("dots.get"),
        "Read the local Dots status, connection state, and attached computer metadata.",
        &[],
    ),
    (
        "dots_threads",
        Some("dots.threads"),
        "List the Dot root and task threads visible to this machine.",
        &[],
    ),
    (
        "dots_thread_read",
        Some("dots.thread.read"),
        "Read one Dot thread summary and recent turns.",
        &[],
    ),
    (
        "dots_thread_send",
        Some("dots.thread.send"),
        "Send or queue a message in a Dot thread.",
        &[],
    ),
    (
        "dots_thread_interrupt",
        Some("dots.thread.interrupt"),
        "Interrupt the active turn of a Dot thread.",
        &[],
    ),
    (
        "dots_thread_requests",
        Some("dots.thread.requests"),
        "List pending interactive requests on a Dot thread.",
        &[],
    ),
    (
        "dots_thread_respond",
        Some("dots.thread.respond"),
        "Respond to a pending interactive request on a Dot thread. Send only a response the user authorized.",
        &[],
    ),
    (
        "dots_task_updates",
        Some("dots.task.updates"),
        "Read updates for a Dot task.",
        &[],
    ),
    (
        "dots_resume",
        Some("dots.resume"),
        "Resume the Dot runtime.",
        &[],
    ),
    (
        "mcp_configure",
        Some("mcp.configure"),
        "Configure an MCP server in global or project configuration at an existing absolute directory.",
        &[],
    ),
    (
        "provider_configure",
        Some("provider.configure"),
        "Configure a model provider in global or project configuration at an existing absolute directory.",
        &[],
    ),
    (
        "credential_activate",
        Some("credential.activate"),
        "Activate a stored credential at an existing absolute directory.",
        &[],
    ),
    (
        "credential_refresh",
        Some("credential.refresh"),
        "Refresh a stored credential at an existing absolute directory.",
        &[],
    ),
    (
        "credential_remove",
        Some("credential.remove"),
        "Remove a stored credential at an existing absolute directory.",
        &[],
    ),
    (
        "credential_update",
        Some("credential.update"),
        "Update the label of a stored credential at an existing absolute directory.",
        &[],
    ),
    (
        "integration_connect_key",
        Some("integration.connect.key"),
        "Connect an integration using an API key at an existing absolute directory. Send only a key the user supplied.",
        &[],
    ),
    (
        "integration_oauth_connect",
        Some("integration.oauth.connect"),
        "Start an OAuth connection attempt for an integration at an existing absolute directory.",
        &[],
    ),
    (
        "integration_oauth_status",
        Some("integration.oauth.status"),
        "Read the status of an integration OAuth connection attempt at an existing absolute directory.",
        &[],
    ),
    (
        "integration_oauth_complete",
        Some("integration.oauth.complete"),
        "Complete an integration OAuth connection attempt at an existing absolute directory.",
        &[],
    ),
    (
        "integration_oauth_cancel",
        Some("integration.oauth.cancel"),
        "Cancel an integration OAuth connection attempt at an existing absolute directory.",
        &[],
    ),
];

static SPECS: LazyLock<Vec<Spec>> =
    LazyLock::new(|| ROWS.iter().map(|row| build(row, false)).collect());
static DIRECT_SPECS: LazyLock<Vec<Spec>> = LazyLock::new(|| {
    ROWS.iter()
        .chain(DIRECT_ROWS)
        .map(|row| build(row, true))
        .collect()
});
static TOOLS: LazyLock<Vec<Tool>> = LazyLock::new(|| {
    SPECS
        .iter()
        .map(|spec| Tool {
            name: spec.tool.name,
            operation: spec.tool.operation,
            mutation: spec.tool.mutation,
        })
        .collect()
});

pub fn tools() -> &'static [Tool] {
    TOOLS.as_slice()
}

pub(super) fn specs() -> &'static [Spec] {
    SPECS.as_slice()
}

pub(super) fn spec(name: &str) -> Option<&'static Spec> {
    SPECS.iter().find(|spec| spec.tool.name == name)
}

pub(super) fn direct_specs() -> &'static [Spec] {
    DIRECT_SPECS.as_slice()
}

pub(super) fn direct_spec(name: &str) -> Option<&'static Spec> {
    DIRECT_SPECS.iter().find(|spec| spec.tool.name == name)
}

fn build(row: &Row, allow_location: bool) -> Spec {
    let (name, operation, description, rules) = *row;
    let descriptor = operation.map(|operation| {
        OPERATIONS
            .iter()
            .find(|descriptor| descriptor.diagnostic_name == operation)
            .expect("Relay MCP tool names a generated operation")
    });
    let scope = descriptor.map_or(Scope::Machine, |descriptor| scope(name, descriptor));
    let mut spec = Spec {
        tool: Tool {
            name,
            operation,
            mutation: descriptor
                .is_none_or(|descriptor| descriptor.mutation == v5::MutationClass::Mutation as i32),
        },
        description,
        rules,
        scope,
        descriptor,
        schema: JsonValue::Null,
    };
    spec.schema = arguments(&spec, allow_location);
    spec
}

fn scope(name: &str, descriptor: &v5::OperationDescriptor) -> Scope {
    let relayed = ROWS.iter().any(|row| row.0 == name);
    let relay = descriptor
        .role_scopes
        .iter()
        .find(|entry| relayed && entry.role == v5::PeerRole::Relay as i32)
        .map_or_else(|| vec![descriptor.scope], |entry| entry.scopes.clone());
    let has = |kind: v5::ScopeKind| relay.contains(&(kind as i32));
    if has(v5::ScopeKind::Workspace) && (name.starts_with("workspace_") || name == "session_create")
    {
        return Scope::Workspace;
    }
    if has(v5::ScopeKind::Session)
        && has(v5::ScopeKind::Machine)
        && !name.starts_with("incident_guidance")
    {
        return Scope::OptionalSession;
    }
    if has(v5::ScopeKind::Form) {
        return Scope::Form;
    }
    if has(v5::ScopeKind::Session) {
        return Scope::Session;
    }
    if has(v5::ScopeKind::Global) {
        return Scope::Global;
    }
    if has(v5::ScopeKind::Location) {
        return Scope::Location;
    }
    Scope::Machine
}

pub(super) fn injected(spec: &Spec) -> Option<&'static str> {
    if !matches!(
        spec.scope,
        Scope::Session | Scope::Form | Scope::OptionalSession
    ) {
        return None;
    }
    let params = domain_json::message(&spec.descriptor?.request_type)?
        .fields
        .iter()
        .find(|field| field.name == "params")?;
    let params = domain_json::message(params.target)?;
    ["sessionID", "parentID"]
        .into_iter()
        .find(|name| params.fields.iter().any(|field| field.name == *name))
}

pub(super) fn defaulted(spec: &Spec) -> Vec<&'static str> {
    spec.descriptor
        .and_then(|descriptor| domain_json::message(&descriptor.request_type))
        .map(|request| {
            request
                .fields
                .iter()
                .filter(|field| field.name != "params" && field.required && defaultable(field))
                .map(|field| field.name)
                .collect()
        })
        .unwrap_or_default()
}

fn defaultable(field: &domain_json::Field) -> bool {
    field.kind == 11
        && domain_json::message(field.target).is_some_and(|message| {
            message.oneofs.is_empty()
                && !matches!(message.fields, [only] if only.repeated)
                && message.fields.iter().all(|item| !item.required)
        })
}

fn arguments(spec: &Spec, allow_location: bool) -> JsonValue {
    let session = pattern("ses", 128, true);
    let mut properties = Vec::new();
    let mut required = Vec::new();
    match spec.scope {
        Scope::Session | Scope::Form => {
            properties.push(("sessionID", session));
            required.push("sessionID");
        }
        Scope::OptionalSession => properties.push(("sessionID", session)),
        Scope::Workspace => {
            properties.push((
                "workspace",
                object([
                    ("type", string("string")),
                    ("minLength", JsonValue::Number(1.0)),
                    ("maxLength", JsonValue::Number(256.0)),
                ]),
            ));
            required.push("workspace");
        }
        Scope::Location => {
            properties.push(("directory", text_schema(4096)));
            required.push("directory");
        }
        Scope::Machine | Scope::Global => {}
    }
    if let Some((schema, needed)) = input(spec, allow_location) {
        properties.push(("input", schema));
        if needed {
            required.push("input");
        }
    }
    record(properties, required)
}

fn input(spec: &Spec, allow_location: bool) -> Option<(JsonValue, bool)> {
    if spec.tool.name == DIRECTORY {
        let model = domain_json::message("ycoding.v5.session_create_Request_payload")
            .and_then(|payload| payload.fields.iter().find(|field| field.name == "model"))
            .map(|field| message_schema(field.target, "", spec, allow_location, &mut Vec::new()))
            .unwrap_or(JsonValue::Object(Default::default()));
        return Some((
            record(
                vec![
                    ("id", pattern("ses", 128, true)),
                    ("directory", text_schema(4096)),
                    ("agent", text_schema(128)),
                    ("model", model),
                    ("title", title_schema()),
                ],
                vec!["id", "directory"],
            ),
            true,
        ));
    }
    match spec.tool.name {
        "session_goal_stop" => {
            return Some((
                record(
                    vec![(
                        "expectedRevision",
                        object([
                            ("type", string("integer")),
                            ("minimum", JsonValue::Number(0.0)),
                            ("maximum", JsonValue::Number(9_007_199_254_740_991.0)),
                        ]),
                    )],
                    vec![],
                ),
                false,
            ));
        }
        "session_goal_set" => {
            return Some((
                record(
                    vec![(
                        "payload",
                        record(
                            vec![
                                (
                                    "goal",
                                    object([
                                        ("type", string("string")),
                                        ("minLength", JsonValue::Number(1.0)),
                                    ]),
                                ),
                                (
                                    "maxNoProgress",
                                    object([
                                        ("type", string("integer")),
                                        ("minimum", JsonValue::Number(1.0)),
                                        ("maximum", JsonValue::Number(9_007_199_254_740_991.0)),
                                    ]),
                                ),
                                (
                                    "generation",
                                    object([
                                        ("type", string("integer")),
                                        ("minimum", JsonValue::Number(1.0)),
                                        ("maximum", JsonValue::Number(9_007_199_254_740_991.0)),
                                    ]),
                                ),
                            ],
                            vec!["goal"],
                        ),
                    )],
                    vec!["payload"],
                ),
                true,
            ));
        }
        _ => {}
    }
    let request = domain_json::message(&spec.descriptor?.request_type)?;
    let skip = injected(spec);
    let mut properties = Vec::new();
    let mut required = Vec::new();
    for field in request.fields.iter() {
        let (schema, needed) = if field.name == "params" {
            let params = domain_json::message(field.target)?;
            let remaining = params
                .fields
                .iter()
                .filter(|item| Some(item.name) != skip)
                .collect::<Vec<_>>();
            if remaining.is_empty() {
                continue;
            }
            let needed = remaining.iter().any(|item| item.required);
            (
                record(
                    remaining
                        .into_iter()
                        .map(|item| {
                            (
                                item.name,
                                field_schema(item, "params", spec, allow_location, &mut Vec::new()),
                            )
                        })
                        .collect(),
                    params
                        .fields
                        .iter()
                        .filter(|item| item.required && Some(item.name) != skip)
                        .map(|item| item.name)
                        .collect(),
                ),
                needed,
            )
        } else {
            (
                message_schema(
                    field.target,
                    field.name,
                    spec,
                    allow_location,
                    &mut Vec::new(),
                ),
                field.required && !defaultable(field),
            )
        };
        if needed {
            required.push(field.name);
        }
        properties.push((field.name, schema));
    }
    if properties.is_empty() {
        return None;
    }
    let needed = !required.is_empty();
    Some((record(properties, required), needed))
}

fn message_schema(
    name: &str,
    path: &str,
    spec: &Spec,
    allow_location: bool,
    stack: &mut Vec<String>,
) -> JsonValue {
    if name == "ycoding.v5.LosslessString" {
        return object([("type", string("string"))]);
    }
    if name == "ycoding.v5.Value" || stack.iter().any(|item| item == name) {
        return JsonValue::Object(Default::default());
    }
    let Some(message) = domain_json::message(name) else {
        return JsonValue::Object(Default::default());
    };
    stack.push(name.to_owned());
    let schema = if let [field] = message.fields
        && field.repeated
    {
        if field.name == "entries" && field.kind == 11 {
            let value = domain_json::message(field.target)
                .and_then(|entry| entry.fields.iter().find(|item| item.name == "value"))
                .map(|item| field_schema(item, path, spec, allow_location, stack))
                .unwrap_or(JsonValue::Object(Default::default()));
            object([("type", string("object")), ("additionalProperties", value)])
        } else {
            array_schema(
                field,
                scalar_schema(field, path, spec, allow_location, stack),
            )
        }
    } else if message.oneofs.len() == 1 && message.fields.iter().all(|field| field.oneof.is_some())
    {
        JsonValue::Object({
            let mut union = ycoding_core::ycoding_schema::JsonObject::new();
            union.insert(
                "anyOf".into(),
                JsonValue::Array(
                    message
                        .fields
                        .iter()
                        .map(|field| {
                            if field.name == "clear" {
                                return object([("type", string("null"))]);
                            }
                            if let Some(literal) = field.literal {
                                return object([(
                                    "const",
                                    ycoding_core::ycoding_schema::parse_json(literal)
                                        .unwrap_or(JsonValue::Null),
                                )]);
                            }
                            scalar_schema(field, path, spec, allow_location, stack)
                        })
                        .collect(),
                ),
            );
            union
        })
    } else {
        record(
            message
                .fields
                .iter()
                .filter(|field| {
                    (allow_location || field.name != "location")
                        && !absent(spec, &join(path, field.name))
                })
                .map(|field| {
                    (
                        field.name,
                        field_schema(field, path, spec, allow_location, stack),
                    )
                })
                .collect(),
            message
                .fields
                .iter()
                .filter(|field| {
                    (field.required || required(spec, &join(path, field.name)))
                        && (allow_location || field.name != "location")
                })
                .map(|field| field.name)
                .collect(),
        )
    };
    stack.pop();
    schema
}

fn field_schema(
    field: &domain_json::Field,
    path: &str,
    spec: &Spec,
    allow_location: bool,
    stack: &mut Vec<String>,
) -> JsonValue {
    let item = scalar_schema(field, path, spec, allow_location, stack);
    if field.repeated {
        return array_schema(field, item);
    }
    item
}

fn scalar_schema(
    field: &domain_json::Field,
    path: &str,
    spec: &Spec,
    allow_location: bool,
    stack: &mut Vec<String>,
) -> JsonValue {
    let path = join(path, field.name);
    if let Some(rule) = spec
        .rules
        .iter()
        .filter(|(target, _)| *target == path)
        .map(|(_, rule)| *rule)
        .find(|rule| !matches!(rule, Rule::Required | Rule::Absent))
    {
        return match rule {
            Rule::Prefix(prefix, max) => pattern(prefix, max, false),
            Rule::Session => pattern("ses", 128, true),
            Rule::Shell => object([
                ("type", string("string")),
                ("minLength", JsonValue::Number(1.0)),
                ("maxLength", JsonValue::Number(128.0)),
                ("pattern", string("^sh_[A-Za-z0-9]+$")),
            ]),
            _ => object([
                ("type", string("string")),
                ("minLength", JsonValue::Number(1.0)),
                ("pattern", string("^[\\s\\S]*\\S[\\s\\S]*$")),
            ]),
        };
    }
    match field.kind {
        11 if field.target == "ycoding.v5.LosslessString" => string_schema(field),
        11 => message_schema(field.target, &path, spec, allow_location, stack),
        14 => {
            let values = domain_json::enumeration(field.target)
                .map(|item| {
                    item.values
                        .iter()
                        .map(|value| string(item.text(value)))
                        .collect()
                })
                .unwrap_or_default();
            object([
                ("type", string("string")),
                ("enum", JsonValue::Array(values)),
            ])
        }
        9 => string_schema(field),
        8 => object([("type", string("boolean"))]),
        1 => object([("type", string("number"))]),
        3 | 4 | 5 | 13 => integer_schema(field),
        _ => JsonValue::Object(Default::default()),
    }
}

const SAFE_INTEGER: i128 = 9_007_199_254_740_991;

fn integer_schema(field: &domain_json::Field) -> JsonValue {
    let (mut minimum, mut maximum) = match field.kind {
        4 => (0, SAFE_INTEGER),
        5 => (i128::from(i32::MIN), i128::from(i32::MAX)),
        13 => (0, i128::from(u32::MAX)),
        _ => (-SAFE_INTEGER, SAFE_INTEGER),
    };
    if let Some(constraints) = field.constraints {
        if let Some(bound) = constraints.integer_min {
            minimum = minimum.max(bound);
        }
        if let Some(bound) = constraints.integer_max {
            maximum = maximum.min(bound);
        }
    }
    object([
        ("type", string("integer")),
        ("minimum", JsonValue::Number(minimum as f64)),
        ("maximum", JsonValue::Number(maximum as f64)),
    ])
}

fn string_schema(field: &domain_json::Field) -> JsonValue {
    let mut schema = ycoding_core::ycoding_schema::JsonObject::new();
    schema.insert("type".into(), string("string"));
    if let Some(constraints) = field.constraints {
        if let Some(min) = constraints.utf16_min {
            schema.insert("minLength".into(), JsonValue::Number(min as f64));
        }
        if let Some(max) = constraints.utf16_max {
            schema.insert("maxLength".into(), JsonValue::Number(max as f64));
        }
    }
    JsonValue::Object(schema)
}

fn array_schema(field: &domain_json::Field, item: JsonValue) -> JsonValue {
    let mut schema = ycoding_core::ycoding_schema::JsonObject::new();
    schema.insert("type".into(), string("array"));
    schema.insert("items".into(), item);
    if let Some(constraints) = field.constraints {
        if let Some(min) = constraints.count_min {
            schema.insert("minItems".into(), JsonValue::Number(min as f64));
        }
        if let Some(max) = constraints.count_max {
            schema.insert("maxItems".into(), JsonValue::Number(max as f64));
        }
    }
    JsonValue::Object(schema)
}

fn join(path: &str, name: &str) -> String {
    if path.is_empty() {
        return name.to_owned();
    }
    format!("{path}.{name}")
}

fn absent(spec: &Spec, path: &str) -> bool {
    spec.rules
        .iter()
        .any(|(target, rule)| *target == path && *rule == Rule::Absent)
}

fn required(spec: &Spec, path: &str) -> bool {
    spec.rules
        .iter()
        .any(|(target, rule)| *target == path && *rule == Rule::Required)
}

fn pattern(prefix: &str, max: usize, session: bool) -> JsonValue {
    object([
        ("type", string("string")),
        ("minLength", JsonValue::Number(1.0)),
        ("maxLength", JsonValue::Number(max as f64)),
        (
            "pattern",
            string(&if session {
                "^ses[A-Za-z0-9_-]+$".to_owned()
            } else {
                format!("^{prefix}[A-Za-z0-9_-]+$")
            }),
        ),
    ])
}

fn title_schema() -> JsonValue {
    const CONTROL: &str = r"\u0000-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069";
    object([
        ("type", string("string")),
        ("minLength", JsonValue::Number(1.0)),
        (
            "maxLength",
            JsonValue::Number(crate::session_create::TITLE_MAX_CHARS as f64),
        ),
        (
            "pattern",
            string(&format!(
                r"^[^\s{CONTROL}](?:[^{CONTROL}]*[^\s{CONTROL}])?$"
            )),
        ),
    ])
}

fn text_schema(max: u32) -> JsonValue {
    object([
        ("type", string("string")),
        ("minLength", JsonValue::Number(1.0)),
        ("maxLength", JsonValue::Number(f64::from(max))),
    ])
}

fn record(properties: Vec<(&str, JsonValue)>, required: Vec<&str>) -> JsonValue {
    let mut schema = ycoding_core::ycoding_schema::JsonObject::new();
    schema.insert("type".into(), string("object"));
    let mut fields = ycoding_core::ycoding_schema::JsonObject::new();
    for (name, value) in properties {
        fields.insert(name.into(), value);
    }
    schema.insert("properties".into(), JsonValue::Object(fields));
    if !required.is_empty() {
        schema.insert(
            "required".into(),
            JsonValue::Array(required.into_iter().map(string).collect()),
        );
    }
    schema.insert("additionalProperties".into(), JsonValue::Bool(false));
    JsonValue::Object(schema)
}

pub(super) fn listing() -> JsonValue {
    JsonValue::Array(
        specs()
            .iter()
            .map(|spec| {
                object([
                    ("name", string(spec.tool.name)),
                    ("description", string(spec.description)),
                    ("inputSchema", spec.schema.clone()),
                    (
                        "annotations",
                        object([
                            ("readOnlyHint", JsonValue::Bool(!spec.tool.mutation)),
                            ("destructiveHint", JsonValue::Bool(spec.tool.mutation)),
                            ("idempotentHint", JsonValue::Bool(!spec.tool.mutation)),
                            ("openWorldHint", JsonValue::Bool(false)),
                        ]),
                    ),
                ])
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::{direct_spec, spec};
    use crate::connector::mcp::json::get;
    use ycoding_core::ycoding_schema::JsonValue;

    fn at<'a>(mut value: &'a JsonValue, path: &[&str]) -> Option<&'a JsonValue> {
        for segment in path {
            value = get(value, segment)?;
        }
        Some(value)
    }

    #[test]
    fn schema_emits_protobuf_integer_text_and_count_constraints() {
        let subagent_list = spec("session_subagent_list").expect("session_subagent_list spec");
        assert_eq!(
            at(
                &subagent_list.schema,
                &[
                    "properties",
                    "input",
                    "properties",
                    "query",
                    "properties",
                    "limit",
                    "minimum"
                ],
            ),
            Some(&JsonValue::Number(1.0))
        );
        assert_eq!(
            at(
                &subagent_list.schema,
                &[
                    "properties",
                    "input",
                    "properties",
                    "query",
                    "properties",
                    "limit",
                    "maximum"
                ],
            ),
            Some(&JsonValue::Number(10.0))
        );

        let snapshot = spec("session_snapshot").expect("session_snapshot spec");
        assert_eq!(
            at(
                &snapshot.schema,
                &[
                    "properties",
                    "input",
                    "properties",
                    "query",
                    "properties",
                    "limit",
                    "minimum"
                ],
            ),
            Some(&JsonValue::Number(1.0))
        );
        assert_eq!(
            at(
                &snapshot.schema,
                &[
                    "properties",
                    "input",
                    "properties",
                    "query",
                    "properties",
                    "limit",
                    "maximum"
                ],
            ),
            Some(&JsonValue::Number(200.0))
        );
        assert_eq!(
            at(
                &snapshot.schema,
                &[
                    "properties",
                    "input",
                    "properties",
                    "query",
                    "properties",
                    "before",
                    "minLength"
                ],
            ),
            Some(&JsonValue::Number(1.0))
        );
        assert_eq!(
            at(
                &snapshot.schema,
                &[
                    "properties",
                    "input",
                    "properties",
                    "query",
                    "properties",
                    "before",
                    "maxLength"
                ],
            ),
            Some(&JsonValue::Number(256.0))
        );

        let thread_read = direct_spec("dots_thread_read").expect("dots_thread_read direct spec");
        assert_eq!(
            at(
                &thread_read.schema,
                &[
                    "properties",
                    "input",
                    "properties",
                    "query",
                    "properties",
                    "limit",
                    "minimum"
                ],
            ),
            Some(&JsonValue::Number(1.0))
        );
        assert_eq!(
            at(
                &thread_read.schema,
                &[
                    "properties",
                    "input",
                    "properties",
                    "query",
                    "properties",
                    "limit",
                    "maximum"
                ],
            ),
            Some(&JsonValue::Number(50.0))
        );
        assert_eq!(
            at(
                &thread_read.schema,
                &[
                    "properties",
                    "input",
                    "properties",
                    "query",
                    "properties",
                    "cursor",
                    "minLength"
                ],
            ),
            Some(&JsonValue::Number(1.0))
        );
        assert_eq!(
            at(
                &thread_read.schema,
                &[
                    "properties",
                    "input",
                    "properties",
                    "query",
                    "properties",
                    "cursor",
                    "maxLength"
                ],
            ),
            Some(&JsonValue::Number(4096.0))
        );

        let prompt_costs = spec("session_prompt_costs").expect("session_prompt_costs spec");
        assert_eq!(
            at(
                &prompt_costs.schema,
                &[
                    "properties",
                    "input",
                    "properties",
                    "query",
                    "properties",
                    "inputIDs",
                    "minItems",
                ],
            ),
            Some(&JsonValue::Number(1.0))
        );
        assert_eq!(
            at(
                &prompt_costs.schema,
                &[
                    "properties",
                    "input",
                    "properties",
                    "query",
                    "properties",
                    "inputIDs",
                    "maxItems",
                ],
            ),
            Some(&JsonValue::Number(100.0))
        );

        let thread_respond =
            direct_spec("dots_thread_respond").expect("dots_thread_respond direct spec");
        assert_eq!(
            at(
                &thread_respond.schema,
                &[
                    "properties",
                    "input",
                    "properties",
                    "payload",
                    "properties",
                    "answers",
                    "additionalProperties",
                    "minItems",
                ],
            ),
            Some(&JsonValue::Number(1.0))
        );
        assert_eq!(
            at(
                &thread_respond.schema,
                &[
                    "properties",
                    "input",
                    "properties",
                    "payload",
                    "properties",
                    "answers",
                    "additionalProperties",
                    "maxItems",
                ],
            ),
            Some(&JsonValue::Number(16.0))
        );
        assert_eq!(
            at(
                &thread_respond.schema,
                &[
                    "properties",
                    "input",
                    "properties",
                    "payload",
                    "properties",
                    "answers",
                    "additionalProperties",
                    "items",
                    "maxLength",
                ],
            ),
            Some(&JsonValue::Number(4000.0))
        );

        let permission_reply =
            spec("session_permission_reply").expect("session_permission_reply spec");
        assert_eq!(
            at(
                &permission_reply.schema,
                &[
                    "properties",
                    "input",
                    "properties",
                    "params",
                    "properties",
                    "requestID",
                    "pattern",
                ],
            ),
            Some(&JsonValue::String("^per_[A-Za-z0-9_-]+$".into()))
        );
        assert_eq!(
            at(
                &permission_reply.schema,
                &[
                    "properties",
                    "input",
                    "properties",
                    "params",
                    "properties",
                    "requestID",
                    "maxLength",
                ],
            ),
            Some(&JsonValue::Number(128.0))
        );
    }
}
