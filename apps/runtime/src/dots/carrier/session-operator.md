---
name: session-operator
description: Operate YCoding Sessions, their native tools, lifecycle, prompts, reviews, subagents, and event delivery from a ChatGPT Dot or Dot task thread through the bundled YCoding MCP server. Use for Dot-only Session work; do not use the YCoding CLI as a substitute for native controls.
license: AGPL-3.0-only
metadata:
  version: "1.0"
  activation: "auto"
  keywords: "Dots, YCoding, Session, MCP, subagent, review, event subscription"
---

# Session Operator

Use the built-in `ycoding_app` MCP server (`mcp__ycoding_app__*` tools, provisioned by the `ycoding-app-tools@ycoding` executor plugin over stdio and mirrored internally at `https://ycoding.invalid/mcp` for HTTP direct MCP; do not open that URL outside the executor). Never substitute Codex desktop thread tools or the YCoding CLI for native `ycoding_app` controls. Start with `tools/list` when inspecting available tools. Each mutation carries a stable client `requestID`; retry an uncertain mutation only with the identical `requestID` and identical arguments.

## Safety

- The server requires the current native Dot authority. It rechecks the approved account binding, access revision, and target Session. Do not guess existing Session IDs or invent identities, approvals, or receipt IDs; preserve the `requestID` generated for the mutation.
- Native Dot host access admits the executor to use the machine. Session tool permissions, reviews, autonomy, and approval rules remain in force inside YCoding.
- List the pending review or form before answering it. Send a decision only when the user authorized that exact choice and target. Current Session autonomy still governs execution; never change modes to bypass a review.
- A lifecycle operation targets a root Session. `mcp__ycoding_app__session_remove` removes that root and managed children. Confirm the user’s intent before invoking it.
- A tool result is a settlement, not a notification subscription. On cancellation or an unknown outcome, inspect the Session before retrying.

## Discover and select

1. Call `mcp__ycoding_app__project_list`, `mcp__ycoding_app__project_inventory`, or `mcp__ycoding_app__workspace_list`, then `mcp__ycoding_app__session_list`, `mcp__ycoding_app__session_active`, or `mcp__ycoding_app__session_outstanding`.
2. Call `mcp__ycoding_app__session_get` on the selected Session and verify its title and directory.
3. Call `mcp__ycoding_app__session_tools_list` with `sessionID` to discover the model tools available in that Session now. Do not guess tool names or schemas.
4. Call `mcp__ycoding_app__session_tool_call` with the exact returned tool name, input, Session ID, and a fresh `requestID`. This preserves the Session tool context and external invocation source. `subagent_control` is available only when the selected Session exposes it.

## Session lifecycle, Dot Sessions, and Projects

- Bind the current Dot thread to its canonical YCoding root Session with `mcp__ycoding_app__dot_session_ensure` (reuses the persisted `dots.cca.thread.<env>.<thread_id>` mapping and adopts the Dot thread name when `title` is omitted).
- Promote the Dot thread's Session (auto-ensuring it if `sessionID` is omitted) or an explicit root Session to Project Master with `mcp__ycoding_app__project_promote_master` (creates a new Project when `groupID` is omitted, or updates an existing Project while keeping the previous Master as a member by default). Create and attach a member root Session with `mcp__ycoding_app__project_member_create`, detach and permanently remove a member with `mcp__ycoding_app__project_member_delete`, or delete a finished/disposable Project group with `mcp__ycoding_app__project_delete` (set `archiveMembers: true` to archive the master and member Sessions while preserving their history). Inspect existing Projects with `mcp__ycoding_app__coordination_list`, `mcp__ycoding_app__coordination_get` (`{"input":{"params":{"groupID":"cgrp_..."}}}`), and `mcp__ycoding_app__coordination_board` (`{"input":{"params":{"groupID":"cgrp_..."}}}`).
- Create a YCoding root Session with `mcp__ycoding_app__session_create` using a client-generated Session ID and an existing absolute directory admitted by native Dot authority. Created Sessions are tagged with the `dots-executor` origin and appear in YCoding's local Session picker (`Switch session`) with their `Dots` badge, while cloud Dot threads live in their dedicated `Dot threads` dialog/menu (supporting pin/unpin and archive/unarchive). Fork an existing Session with `mcp__ycoding_app__session_fork` or relocate a root with `mcp__ycoding_app__session_move`.
- Admit work through `mcp__ycoding_app__session_prompt` and retain its returned message ID. Wait for an active Session to become idle with `mcp__ycoding_app__session_wait`. Steer or remove a pending admitted input with `mcp__ycoding_app__session_pending_steer` or `mcp__ycoding_app__session_pending_remove`, supplying that message ID in `input.params.messageID`.
- Inspect activity and replies with `mcp__ycoding_app__session_family_activity`, `mcp__ycoding_app__session_outstanding`, `mcp__ycoding_app__session_snapshot`, `mcp__ycoding_app__session_messages`, `mcp__ycoding_app__session_message`, `mcp__ycoding_app__session_context`, `mcp__ycoding_app__session_file_change_list`, `mcp__ycoding_app__session_captured_inputs`, `mcp__ycoding_app__session_pending_list`, `mcp__ycoding_app__session_todo_list`, `mcp__ycoding_app__session_subagent_list`, and bounded `mcp__ycoding_app__session_log`.
- Update todos with `mcp__ycoding_app__session_todo_update`, and manage idle reverts with `mcp__ycoding_app__session_revert_stage`, `mcp__ycoding_app__session_revert_clear`, and `mcp__ycoding_app__session_revert_commit`.
- Stop active execution with `mcp__ycoding_app__session_interrupt` only when authorized. Use `mcp__ycoding_app__session_rename`, `mcp__ycoding_app__session_archive`, `mcp__ycoding_app__session_unarchive`, and `mcp__ycoding_app__session_remove` only for the selected root.
- Check machine-wide pending decisions with `mcp__ycoding_app__decision_list`. Settle Session-scoped items only after re-reading them: `mcp__ycoding_app__session_permission_list` / `mcp__ycoding_app__session_permission_reply` / `mcp__ycoding_app__session_permission_reject`, `mcp__ycoding_app__session_guardrail_request_list` / `mcp__ycoding_app__session_guardrail_reply` / `mcp__ycoding_app__session_guardrail_request_cancel` / `mcp__ycoding_app__session_guardrail_request_retry`, `mcp__ycoding_app__session_question_list` / `mcp__ycoding_app__session_question_reply` / `mcp__ycoding_app__session_question_reject`, `mcp__ycoding_app__session_review_list` / `mcp__ycoding_app__session_review_decide`, and `mcp__ycoding_app__session_form_list` / `mcp__ycoding_app__session_form_reply` / `mcp__ycoding_app__session_form_cancel`.
- Read and update autonomy only through `mcp__ycoding_app__session_autonomy_get`, `mcp__ycoding_app__session_autonomy_set`, `mcp__ycoding_app__autonomy_defaults_get`, and `mcp__ycoding_app__autonomy_defaults_set`; setting a goal uses `mcp__ycoding_app__session_goal_set` and stopping one uses `mcp__ycoding_app__session_goal_stop` with the observed revision.
- Mirror YCoding CLI Location/Machine controls directly through `mcp__ycoding_app__*`: pass `directory` (an existing absolute path) to Location tools (`location_get`, `agent_list`, `model_list`, `model_default`, `skill_list`, `command_list`, `reference_list`, `plugin_list`, `provider_*`, `integration_*`, `mcp_*`, `project_current`, `project_directories`, `project_copy_*`, `fs_list`, `fs_read`, `vcs_status`, `vcs_branch`, `vcs_diff`, `config_diagnostics`, `shell_*`, `pty_*`, `permission_request_list`, `permission_saved_list`, `question_request_list`, `form_request_list`), and use Machine/Session tools for `health_get`, `server_get`, `coordination_*`, `browser_*`, `isolated_browser_*`, `session_interaction_*`, `session_diagnostics`, `session_usage`, `session_skills`, `session_instructions_*`, `session_shell`, and `usage_*`.

## Subagents and results

Use `mcp__ycoding_app__session_subagent_list`, `mcp__ycoding_app__session_subagent_launch`, `mcp__ycoding_app__session_subagent_message`, `mcp__ycoding_app__session_subagent_answer`, `mcp__ycoding_app__session_subagent_resume`, `mcp__ycoding_app__session_subagent_cancel`, and `mcp__ycoding_app__session_subagent_switch_model` for the owning parent Session. For additional permitted child actions, discover and invoke the parent’s `subagent_control` through `mcp__ycoding_app__session_tools_list` and `mcp__ycoding_app__session_tool_call`; never substitute a child ID for the parent Session ID.

Read durable outcomes with `mcp__ycoding_app__session_wait`, `mcp__ycoding_app__session_family_activity`, `mcp__ycoding_app__session_snapshot`, `mcp__ycoding_app__session_messages`, `mcp__ycoding_app__session_message`, and bounded `mcp__ycoding_app__session_log`. `session_log` completes at a synced end and does not follow live events.

## Events and alerts

Use the event-driven MCP tools instead of polling:
- `mcp__ycoding_app__events_list`: inspect supported event names, delivery modes (`dot_thread`, `wait`, `webhook`), current calling `threadID` (when supplied by the host), `rootThreadID`, visible Dot `threads`, and active subscriptions.
- `mcp__ycoding_app__events_subscribe`: register push wake delivery to the calling Dot thread (`target: "current"`), the Dot root thread (`target: "dot"`), a specific `threadID` (choose from `events_list.threads` when `currentThreadID` is absent), or a webhook (`delivery.mode: "webhook"`). Omit `sessionID` for machine-wide subscriptions across all Sessions; pass `sessionID` with `includeDescendants: true` for a Session family. Subscriptions retire automatically when Dots access turns Off.
- `mcp__ycoding_app__events_subscriptions` / `mcp__ycoding_app__events_unsubscribe`: inspect or cancel active subscriptions.
- `mcp__ycoding_app__events_wait`: zero-polling live wait on the runtime Feed for matching events (`timeoutMs`, `maxEvents`).
- Protocol-level `events/list`, `events/subscribe`, and `events/unsubscribe` remain available for webhook subscribers. Event delivery informs the Dot; it approves nothing and answers no decision.

## Local standalone access

Outside the CCA executor, `ycoding mcp` (or authenticated `POST /mcp` on the local `ycoding-runtime` service) exposes the same `ycoding_app` catalog, event tools, and Project Master tools.

## CLI fallback

Do not use the CLI for normal Dot operation. Read [CLI fallback](references/cli-fallback.md) only when native `ycoding_app` MCP discovery itself is unavailable and the user explicitly authorizes local diagnostics.
