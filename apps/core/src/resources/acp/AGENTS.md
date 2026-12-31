# ACP guide

The Agent Client Protocol host for downstream provider processes (`claude-agent-acp` and `agy acp`): it spawns the process, speaks ACP over its stdio, and turns one ACP prompt into a `ycoding-ai` language attempt. It must never widen YCoding authority: tool calls reach YCoding only through the private `ycoding` MCP bridge, and the host owns no Session state.

## Owns

- Process launch, ownership and shutdown (`process.rs`), the JSON-RPC client (`client.rs`), session setup and capacity discovery (`mod.rs`), and the prompt loop (`language.rs`).
- The answers to ACP `session/request_permission` (`allow_once` or `reject_once`).

Not here: the bridge contract and tool name mapping (`../downstream/`), the MCP server the provider connects to (`../provider_mcp.rs`, `../provider_mcp/`), Claude sign-in and the SDK route (`../auth/claude/`), the Antigravity launch, settings and tier checks (`apps/core/src/tools/builtin/antigravity.rs` and its folder), and route selection (`apps/core/src/session/runner/antigravity.rs`).

## Layout

| Path | Responsibility |
| --- | --- |
| `mod.rs` | `Spawn`, `Selection`, `Host`, `Connected`, `Error`; discovery of models, Claude capacities and session options |
| `process.rs` | `Process::spawn` in its own process group; group-wide shutdown |
| `client.rs` | JSON-RPC peer: incoming notifications and requests, prompt responses, cancellation |
| `language.rs` | `Conversation`, prompt pump, tool-result resume, `permission_call`, update handling |
| `images.rs`, `images/tests.rs` | [Image-only ACP](../../../../../docs/acp-agent-backends-plan.md#image-only-antigravity-acp). One isolated prompt, no MCP bridge, no permission grants. Stage only selected images after entitlement, bind copy paths and roles to the native call and verify the separate original before cleanup. |
| `conformance.rs` | In-process fake-agent tests for the prompt loop (`#[cfg(test)]`, mounted from `language.rs`) |

## Rules

- The module is Unix-only in practice. Most of `language.rs` and `client.rs` is `#[cfg(unix)]`, and the integration tests start with `#![cfg(unix)]`. Keep new code under the same gates.
- Antigravity `session/new` requests eager registration for the private `ycoding` MCP server only. The prompt and bridge tool guidance name the advertised direct calls so Antigravity uses each tool's argument schema instead of the generic `call_mcp_tool` dispatcher. This does not change the permission checks.
- A permission request is answered with the one-time option only. A bridged `ycoding` call is approved only when it is well formed (`toolCallId`, `args` equal to `rawInput`) and either maps to exactly one tool on the Step's advertised list or is a `list_resources` / `read_resource` call targeting the bridged `ycoding` / `ycoding_<8hex>` server while tools are advertised; every other request—including native Antigravity tools, non-bridged MCP servers, malformed or unmatched bridged calls, or any request when no YCoding tools are advertised—is rejected with `reject_once` / `reject_always`. See [Provider routes](../../../../../docs/acp-agent-backends-plan.md#antigravity-acp-isolation).
- Message chunks, thought chunks, usage updates, and non-bridged `tool_call` / `tool_call_update` notifications become output. A non-bridged call becomes a `tool-call` frame with `providerExecuted: true` once it has `rawInput` or leaves `pending`, then a `tool-result` on `completed` or a `tool-error` on `failed`; its ACP `title`, `kind` and `locations` travel only on the `tool-call` as `providerMetadata.antigravity` (the route's metadata key). `Live.provider_tools` carries calls still open when the pump yields to bridged tools so a later update re-announces them in the Step that observes them. Bridged `ycoding` calls (tracked permission, `mcp_ycoding_` / `mcp__ycoding__` name or title, or `call_mcp_tool` to a `ycoding` server) flow only through `Bridge`. A matching permission that never reaches the bridge can record an explicit failed update at prompt settlement, but a provider update can never dispatch a bridged call or claim its success. Never synthesize a settlement: a call the provider never settles is left open and the runner fails it with the Step's real cause.
- A prompt needs a current user input and a history that still owes it a reply (`awaits_reply` in `language.rs`): the history ends with user input or tool results, or with an unanswered assistant message after the newest input. Provider-owned tool results and reasoning stay in the assistant role. Unselected context such as restored skills, Recall, and runtime observations cannot supersede a current input or hide an assistant answer merely because it uses the user role on the wire. A selected compaction checkpoint can stand in for a pruned input. A newer user input or an existing assistant answer rejects the stale selection locally as `last_role`.
- A downstream process is owned: it is started in its own process group with `kill_on_drop`, and `Process::shutdown` stops the whole group (TERM, then kill after 500 ms) within a 5 second bound. Never leave it running after the attempt that started it.
- The downstream agent owns its inner loop. Nothing here may add a second prompt loop, replay a provider attempt, or let the provider dispatch YCoding tools without going through the runner.
- Keep `ycoding` (Claude) and `mcp_ycoding_` (Antigravity) tool-name prefixes and the downstream contract text in `../downstream/mod.rs`; do not duplicate them here.
- An ACP process's pipe, JSON-RPC and child-wait tasks run on the thread that started it. Start a Session's process only on that Session's `CorePool` core (the runner, or `spawn_pinned` for ingress capacity probes in `apps/core/src/tools/builtin/antigravity/acp.rs`), and start catalog discovery on a pool worker (`CatalogSource::check` in `apps/core/src/tools/builtin/antigravity.rs`), never on the thread serving a client connection.
- The `ycoding` relay socket (`../provider_mcp.rs`) serves its connections concurrently; never await one connection's handshake or service inside the accept loop.
- Launch-path filesystem work runs off the `compio` worker: executable and working-directory checks use `exec::fs::metadata`, and the scratch workspace, the relay socket directory and bind (`Bridge::open*` is async) and the Antigravity executable lookup (`CatalogSource::executable`) run in `exec::spawn_blocking`. `Bridge` and `IsolatedWorkspace` hand their removal to `exec::spawn_blocking` when dropped on a runtime thread.
- Errors shown to users are the fixed `Error` strings in `mod.rs`; never include the downstream process output, credentials or environment in an error.

## Changing it

1. Write the failing test first. Prompt-loop and permission behavior goes in `conformance.rs` (fake agent over duplex streams) or `apps/core/tests/acp_runner.rs`; Antigravity launch and settings in `antigravity_contract.rs` and `antigravity_runner_contract.rs`; Claude route in `claude_code.rs`.
2. A change to what the provider may do on a route is a policy change: update [Architecture § who performs inference](../../../../../docs/architecture.md#who-performs-inference-and-who-runs-tools), `docs/acp-agent-backends-plan.md` and `docs/provider-efficiency.md` in the same change.
3. Keep the `ycoding` bridge behavior in sync with `../downstream/mod.rs` and `../provider_mcp.rs`.

## Checks

- `cargo test --locked -p ycoding-core --test acp_runner --test antigravity_contract --test antigravity_runner_contract --test claude_code`
- `cargo test --locked -p ycoding-core --lib resources::acp::`
- `cargo fmt --all -- --check` and `cargo clippy --locked -p ycoding-core --all-targets -- -D warnings`.
