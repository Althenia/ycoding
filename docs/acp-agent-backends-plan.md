# ACP agent backends — implementation plan

Working plan for making Agent Client Protocol (ACP) agents first-class YCoding execution backends. This is a delivery-tracking artifact, not a product guide; `docs/configuration.md`, `docs/runtime.md` and `specs/` describe current behavior and change only when a phase lands.

## Starting point (verified 2026-12-03)

- Claude (`claude-agent-acp` 0.114.0 + Claude Code 2.1.335) and Antigravity (`agy acp` 1.5.22) both complete subscription turns when driven directly with YCoding's launch settings. The failures users see come from YCoding, not the agents.
- Two unrelated implementations wrap ACP as an `llm::Model`: `resources/auth/claude/{sdk,stream,adapter}.rs` (consumes the private `_claude/sdkMessage` raw stream) and `resources/acp/language.rs` (consumes standard `session/update`). Antigravity discovery runs client-side in the TUI; web does not offer Antigravity.
- `acp::client::Client` kills the connection when 128 queued notifications are not yet drained. Claude emits two notifications per streamed token, so a long fast reply can abort a turn.
- No ACP session identity is persisted. After a runtime restart the conversation is replayed as labeled text.
- Only text and reasoning updates are translated. `tool_call`, `tool_call_update`, `plan`, `usage_update`, mode/config/command updates are dropped. `session/request_permission` is auto-answered `allow_once` for relayed YCoding tools only; `fs/*` and `terminal/*` answer `method_not_found`.
- Antigravity steps record empty usage although `session/prompt` returns authoritative token usage for both agents.

## Target design

### One engine, per-agent descriptors

`resources/acp` owns a single engine. An agent is described by a `Definition`:

| Field | Claude | Antigravity | Generic (config) |
| --- | --- | --- | --- |
| launch | `claude-agent-acp`, env `CLAUDE_CONFIG_DIR=<data>/claude-profiles/<profile>` | `agy … acp --sandbox` | `command`, `args`, `env` |
| account | named profile (directory per profile) | ambient `agy` login, no profile | none / ambient |
| subscription check | `auth/status` account plan, not "Claude API" | `_meta.antigravity.tier` Pro/Ultra | none |
| system prompt | `systemPrompt` override capability | `_meta.antigravity.systemPrompt.append` | prompt preamble |
| native tools | disabled (`tools: []`) — YCoding tools via MCP | denied by settings — YCoding tools via MCP | agent-owned; permissions routed to YCoding |

Provider-specific code is limited to these hooks. Everything else — connection, negotiation, configuration options, prompt streaming, cancellation, permission routing, event translation, usage — is shared.

The user journey is identical for every agent: connect → status check → model/effort discovery → select → run → recover. The only difference is whether connecting creates a named profile (Claude) or links the ambient CLI login (Antigravity).

### Execution unit

An ACP prompt turn spans one or more YCoding Steps. A Step ends when the agent calls a YCoding tool through the MCP relay (YCoding executes it through its normal permission, guardrail and event pipeline; the next Step resumes the same ACP prompt with the result) or when the prompt settles. This keeps the existing Step invariants (one durable Step record per model-visible span, exactly one terminal Step event).

ACP updates map onto existing durable events:

| ACP update | YCoding event |
| --- | --- |
| `agent_message_chunk` / `agent_thought_chunk` | `session.text.*` / `session.reasoning.*` |
| `tool_call` / `tool_call_update` for agent-internal tools | `session.tool.*` with `executed: true` (provider-executed part); diffs and terminal output in `structured` |
| `tool_call` for a relayed YCoding tool | the relay's own call (no duplicate part) |
| `plan` | `todo.updated` / `session_todo` |
| `usage_update.size` | context capacity observation |
| `session/prompt` `usage` | Step tokens (authoritative); cost unpriced for subscriptions |
| `config_option_update`, `current_mode_update` | selection confirmation |

`session/request_permission` for agent-internal tools routes to `Permissions`/`Guardrails` with the action derived from the ACP tool kind; relayed YCoding tools keep the current exact-match pre-approval because YCoding gates them at execution.

### Durable agent-session mapping

A durable `session.agent-session.bound` fact records `{agent, externalSessionID, accountIdentity, fingerprint}`. While the fingerprint (agent, account generation, model, effort, system prompt and tool declarations) matches and the agent advertises `session/resume` or `session/load`, a restarted runtime resumes the external session instead of replaying history. Compaction, revert, fork, model or account change start a new external session with a labeled history replay. An interrupted prompt is never re-sent.

### Generic agents

`acp.agents.<id>` configuration declares `name`, `command`, `args`, `env` and optional `native_tools`. Generic agents run in the Session Location with every permission request routed to YCoding, and YCoding implements the `fs/*` and `terminal/*` client capabilities through its own file and shell services.

## Phases

1. **Engine and reliability.**
   - Done: byte-bounded ACP inbox (bursts no longer drop the connection).
   - Done: Antigravity reuses its ACP session and process across turns, like Claude; launch review once per connection; bounded parking (32 idle, 30 minutes).
   - Done: live subscription smoke tests (`native_acp_antigravity_subscription_read_smoke`, `native_acp_claude_subscription_read_smoke`) with a follow-up turn that must recall the first.
   - Done: Antigravity declines permission requests for its own tools (one-time rejection) instead of failing the turn; native tools never get YCoding authority. Routing agent-owned tools through `Permissions`/`Guardrails` belongs to generic agents (phase 5), whose tools act in the Location through `fs/*` and `terminal/*`.
   - Next: record agent-internal tool calls as provider-executed tool parts.
   - Next: one engine for Claude and Antigravity over standard `session/update`.
2. **Honest usage.** Let `session.step.ended` carry unreported token counts (today they are required finite numbers), then record ACP `session/prompt` usage (an unstable, session-cumulative extension in the Rust SDK) on the Step that settles the prompt and leave intermediate tool-round Steps unreported. Never record zeros for missing data.
3. **Durable mapping and resume.** Persist the external session binding; resume or load after restart without replay; graceful close of parked sessions on runtime shutdown; process failure recovery.
4. **Catalog and connect parity.** Antigravity models from the server catalog like Claude profiles; one connect journey in TUI, web and desktop (Antigravity links the ambient `agy` login, Claude creates a named profile); remove TUI-side Antigravity discovery.
5. **Generic agents.** `acp.agents` configuration, `fs/*` and `terminal/*` client capabilities, isolation.
6. **Rich events.** Plans, commands, modes, configuration options, subagent activity, compaction notices.
7. **Orchestration.** ACP models as subagents and team members; concurrency, cancellation and process-lifetime tests; latency and memory measurements.

## Known provider limitations

- ACP v2 is unstable in the Rust SDK (`unstable_protocol_v2`); YCoding negotiates v1.
- `agy` has no configuration-directory variable: one ambient login per OS user.
- `agy` uses neither `fs/*` nor `terminal/*`; its tools run inside the agent sandbox.
- Claude Agent ACP routes its native tools through Claude Code; YCoding disables them and supplies its own over MCP.
