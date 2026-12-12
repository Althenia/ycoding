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

Use the built-in `ycoding_app` MCP server (`mcp__ycoding_app__*` tools, provisioned by `ycoding-app-tools@ycoding` over stdio and mirrored internally at `https://ycoding.invalid/mcp` for HTTP direct MCP; do not open that URL outside the executor). Never substitute Codex desktop thread tools or the YCoding CLI for native `ycoding_app` controls. Start with `tools/list` when inspecting available tools. Each mutation carries a stable client `requestID`; retry an uncertain mutation only with the identical `requestID` and arguments.

## Safety

- Native Dot authority rechecks the approved account binding, access revision, and target Session. Never guess Session IDs or invent identities, approvals, or receipt IDs; preserve the mutation's `requestID`.
- Native Dot host access admits the executor to use the machine; Session tool permissions, reviews, autonomy, and approval rules remain enforced inside YCoding.
- List the pending review or form before answering it, and send a decision only when the user authorized that exact choice and target. Never change autonomy modes to bypass a review.
- Lifecycle operations target a root Session. `mcp__ycoding_app__session_remove` deletes that root and managed children; confirm user intent first.
- A tool result is a settlement, not an event subscription. On cancellation or an unknown outcome, inspect the Session before retrying.

## Discover and select

1. Call `mcp__ycoding_app__project_list`, `mcp__ycoding_app__project_inventory`, or `mcp__ycoding_app__workspace_list`, then `mcp__ycoding_app__session_list`, `mcp__ycoding_app__session_active`, or `mcp__ycoding_app__session_outstanding`.
2. Call `mcp__ycoding_app__session_get` on the selected Session and verify its title and directory.
3. Call `mcp__ycoding_app__session_tools_list` with `sessionID` to discover all Session built-in and MCP tools (`shell`, `read`, `write`, `edit`, `patch`, `grep`, `glob`, `lsp`, `memory`, `worktree`, `webfetch`, `websearch`, `browser`, `computer`, `interaction`, `project`, `todowrite`, `subagent`, `subagent_control`, `execute`); invoke them through `mcp__ycoding_app__session_tool_call` with `name`, `input`, `sessionID`, and a fresh `requestID`.

## Session lifecycle, Dot Sessions, and Projects

- Bind a Dot thread to its canonical YCoding root Session with `mcp__ycoding_app__dot_session_ensure` (reuses `dots.cca.thread.<env>.<thread_id>` and adopts the thread name when `title` is omitted).
- Manage Projects with `mcp__ycoding_app__project_promote_master` (promotes the Dot thread's Session or an explicit root Session to Project Master, creating a new Project when `groupID` is omitted), `mcp__ycoding_app__project_member_create`, `mcp__ycoding_app__project_member_delete`, `mcp__ycoding_app__project_delete` (`archiveMembers: true` archives members while preserving history), `mcp__ycoding_app__coordination_list`, `mcp__ycoding_app__coordination_get` (`{"input":{"params":{"groupID":"cgrp_..."}}}`), and `mcp__ycoding_app__coordination_board`.
- Create a root Session with `mcp__ycoding_app__session_create` using a client-generated Session ID and an existing absolute directory. Created Sessions carry the `dots-executor` origin in YCoding's local Session picker (`Switch session`), while cloud Dot threads live in the dedicated `Dot threads` dialog (pin/unpin and archive/unarchive). Use `mcp__ycoding_app__session_fork` or `mcp__ycoding_app__session_move` to fork or relocate a root.
- Admit work through `mcp__ycoding_app__session_prompt` and retain its message ID. Subscribe first with `mcp__ycoding_app__events_subscribe` and immediately end your turn so YCoding wakes your thread when events fire; never sit in `session_wait`, `events_wait`, or `session_log` polling loops. Steer or remove pending inputs with `mcp__ycoding_app__session_pending_steer` / `mcp__ycoding_app__session_pending_remove`.
- Inspect activity via `mcp__ycoding_app__session_family_activity`, `mcp__ycoding_app__session_outstanding`, `mcp__ycoding_app__session_snapshot`, `mcp__ycoding_app__session_messages`, `mcp__ycoding_app__session_message`, `mcp__ycoding_app__session_context`, `mcp__ycoding_app__session_file_change_list`, `mcp__ycoding_app__session_captured_inputs`, `mcp__ycoding_app__session_pending_list`, `mcp__ycoding_app__session_todo_list`, `mcp__ycoding_app__session_subagent_list`, and bounded `mcp__ycoding_app__session_log` (does not stream).
- Update todos (`session_todo_update`), idle reverts (`session_revert_stage` / `clear` / `commit`), interrupts (`session_interrupt`), rename/archive/unarchive/remove, and autonomy/goals (`session_autonomy_*`, `autonomy_defaults_*`, `session_goal_set` / `stop`).
- Check pending decisions with `mcp__ycoding_app__decision_list`, then re-read before settling: `session_permission_*`, `session_guardrail_*`, `session_question_list` / `session_question_reply` / `session_question_reject`, `session_review_*`, and `session_form_*`.
- Pass an existing absolute `directory` to Location tools (`location_get`, `agent_list`, `model_*`, `skill_list`, `command_list`, `reference_list`, `plugin_list`, `provider_*`, `integration_*`, `mcp_*`, `project_current`, `project_directories`, `project_copy_*`, `fs_list`, `fs_read`, `vcs_*`, `config_diagnostics`, `shell_*`, `pty_*`, `*_request_list`). Machine/Session tools include `health_get`, `server_get`, `coordination_*`, `browser_*`, `isolated_browser_*`, `session_interaction_*`, `session_diagnostics`, `session_usage`, `session_skills`, `session_instructions_*`, `session_shell`, and `usage_*`.

## Subagents and results

Use `mcp__ycoding_app__session_subagent_list`, `mcp__ycoding_app__session_subagent_launch`, `session_subagent_message`, `session_subagent_answer`, `session_subagent_resume`, `session_subagent_cancel`, and `session_subagent_switch_model` on the owning parent Session; never substitute a child ID for the parent Session ID.

## Events and alerts

Stay event-driven and never poll running Sessions:
1. Call `mcp__ycoding_app__events_subscribe` once before or immediately after `session_prompt` to register push delivery: over the established stdio MCP stream (`delivery.mode: "mcp"`, emitting `notifications/message`), to your calling Dot thread (`target: "current"`, verified on the durable socket and bound to `deliveryMode: "mcp"` if the host's push endpoint cannot resolve an ephemeral subagent thread; never falls back silently to root), to the Dot root thread (`target: "dot"`), to a specific verified Dot `threadID`, or to a webhook (`delivery.mode: "webhook"`).
2. End your turn immediately after subscribing and prompting on a deliverable Dot thread (`deliveryMode: "dot_thread"`). Do not sit in `session_wait` or `session_log` polling loops; wait for YCoding to deliver a short wake (a label, one next action and, for decisions, exact IDs; queued if your thread has an active turn), act on it, and end your turn again until `session.completed` or `session.error`, then call `mcp__ycoding_app__events_unsubscribe`.
3. When `events_subscribe` binds to `deliveryMode: "mcp"` (explicitly or because the thread is not addressable by the ChatGPT push wake endpoint), frames are only transport sends with no host receipt or wake; use `events_wait` on that connection or subscribe from a deliverable coordinator thread. `requireWake: true` fails instead of binding to `mcp`. Subscriptions on a closed connection retire. Default subscriptions cover actionable events (questions, guardrails, permissions, forms, reviews, tasks, `session.status` `idle` and `retry`, blocking `session.autonomy.updated` states `waiting`, `stalled`, and `exhausted`, completion, errors, and coordination) and exclude `session.progress` unless explicitly requested.
- `session.status` (`state=idle`) reports process-local execution cleanup, not work completion; idle can coexist with pending work or open decisions, so check `mcp__ycoding_app__session_outstanding` and `mcp__ycoding_app__decision_list` before treating work as done.
- Question-only subscriptions (`events: ["session.question.changed"]`) also cover managed-child questions (when `includeDescendants` is enabled) and open or free-text Question Forms (`metadata.kind: "question"`), without waking on unrelated forms.
- `mcp__ycoding_app__events_list`: inspect supported event names, delivery modes (`mcp`, `dot_thread`, `webhook`, or `wait`), host-supplied `currentThreadID`, `rootThreadID`, visible Dot `threads`, and active subscriptions.
- `mcp__ycoding_app__events_subscriptions` / `mcp__ycoding_app__events_unsubscribe`: inspect or cancel active subscriptions. Subscriptions retire automatically when Dots access turns Off.
- `mcp__ycoding_app__events_wait` is disabled for deliverable Dot threads and available for standalone callers or active `"mcp"` subscriptions; `mcp__ycoding_app__session_wait` remains a standalone local fallback.
- Protocol-level `events/list`, `events/subscribe`, and `events/unsubscribe` remain available for webhook subscribers. Event delivery informs the Dot; it approves nothing and answers no decision.

## Local standalone access and CLI fallback

Outside the CCA executor, `ycoding mcp` (or authenticated `POST /mcp` on `ycoding-runtime`) exposes the same `ycoding_app` catalog, event tools, and Project Master tools. Do not use the CLI for normal Dot operation; read [CLI fallback](references/cli-fallback.md) only when native `ycoding_app` MCP discovery itself is unavailable and the user explicitly authorizes local diagnostics.
