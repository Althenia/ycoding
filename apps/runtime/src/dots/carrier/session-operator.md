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

Use the bundled `ycoding` MCP server. It is available only through the native Dot executor at `https://ycoding.invalid/mcp`; do not open that URL outside the executor. Start with `tools/list`. Each mutation carries a stable client requestID; retry an uncertain mutation only with the identical requestID and identical arguments.

## Safety

- The server requires the current native Dot authority. It rechecks the approved account binding, access revision, and target Session. Do not guess existing Session IDs or invent identities, approvals, or receipt IDs; preserve the requestID generated for the mutation.
- Native Dot host access admits the executor to use the machine. Session tool permissions, reviews, autonomy, and approval rules remain in force inside YCoding.
- List the pending review or form before answering it. Send a decision only when the user authorized that exact choice and target. Current Session autonomy still governs execution; never change modes to bypass a review.
- A lifecycle operation targets a root Session. `session_remove` removes that root and managed children. Confirm the user’s intent before invoking it.
- A tool result is a settlement, not a notification subscription. On cancellation or an unknown outcome, inspect the Session before retrying.

## Discover and select

1. Call `project_list`, `project_inventory`, or `workspace_list`, then `session_list`, `session_active`, or `session_outstanding`.
2. Call `session_get` on the selected Session and verify its title and directory.
3. Call `session_tools_list` with `sessionID` to discover the model tools available in that Session now. Do not guess tool names or schemas.
4. Call `session_tool_call` with the exact returned tool name, input, Session ID, and a fresh requestID. This preserves the Session tool context and external invocation source. `subagent_control` is available only when the selected Session exposes it.

## Session lifecycle and controls

- Create a root with `session_create` using a client-generated Session ID and an existing absolute directory admitted by native Dot authority. Fork an existing Session with `session_fork` or relocate a root with `session_move`.
- Admit work through `session_prompt` and retain its returned message ID. Wait for an active Session to become idle with `session_wait`. Steer or remove a pending admitted input with `session_pending_steer` or `session_pending_remove`, supplying that message ID in `input.params.messageID`.
- Inspect activity and replies with `session_family_activity`, `session_outstanding`, `session_snapshot`, `session_messages`, `session_message`, `session_context`, `session_file_change_list`, `session_captured_inputs`, `session_pending_list`, `session_todo_list`, `session_subagent_list`, and bounded `session_log`.
- Update todos with `session_todo_update`, and manage idle reverts with `session_revert_stage`, `session_revert_clear`, and `session_revert_commit`.
- Stop active execution with `session_interrupt` only when authorized. Use `session_rename`, `session_archive`, `session_unarchive`, and `session_remove` only for the selected root.
- Check machine-wide pending decisions with `decision_list`. Settle Session-scoped items only after re-reading them: `session_permission_list` / `session_permission_reply` / `session_permission_reject`, `session_guardrail_request_list` / `session_guardrail_reply` / `session_guardrail_request_cancel` / `session_guardrail_request_retry`, `session_question_list` / `session_question_reply` / `session_question_reject`, `session_review_list` / `session_review_decide`, and `session_form_list` / `session_form_reply` / `session_form_cancel`.
- Read and update autonomy only through `session_autonomy_get` and `session_autonomy_set`; setting a goal uses `session_goal_set` and stopping one uses `session_goal_stop` with the observed revision.

## Subagents and results

Use `session_subagent_list`, `session_subagent_launch`, `session_subagent_message`, `session_subagent_answer`, `session_subagent_resume`, `session_subagent_cancel`, and `session_subagent_switch_model` for the owning parent Session. For additional permitted child actions, discover and invoke the parent’s `subagent_control` through `session_tools_list` and `session_tool_call`; never substitute a child ID for the parent Session ID.

Read durable outcomes with `session_wait`, `session_family_activity`, `session_snapshot`, `session_messages`, `session_message`, and bounded `session_log`. `session_log` completes at a synced end and does not follow live events.

## Events and alerts

Use the direct MCP event methods when the server advertises event capability: `events/list`, `events/subscribe`, and `events/unsubscribe`. Subscribe only to the selected Session and retain the returned subscription receipt. Event delivery informs the Dot; it does not approve a permission, guardrail, review, form, or question.

If event capability is unavailable, report that live delivery is unavailable. Do not replace it with polling loops, a TUI, or CLI-only control.

## CLI fallback

Do not use the CLI for normal Dot operation. Read [CLI fallback](references/cli-fallback.md) only when native MCP discovery itself is unavailable and the user explicitly authorizes local diagnostics.
