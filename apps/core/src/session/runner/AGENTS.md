# Runner guide

`runner` is the one prompt loop: it turns a promoted input into Steps, calls the provider executor, dispatches tools, settles each Step and decides whether to continue. It must never gain a second loop, a client dependency or a provider-specific tool executor. The Step rules are in [Steps and provider attempts](../../../../../docs/runtime.md#steps-and-provider-attempts).

## Owns

- Request assembly for a Step, the provider attempt with its retries, fallback and compaction recovery, tool-call dispatch and Step settlement.
- Command and shell ingress (`ingress.rs`), the Goal stall watchdog (`stall.rs`), the continue, recover or complete decision (`react.rs`) and title generation.
- Event publication for a Step (`publisher.rs`, `publication.rs`, `notifier.rs`).

It does not own admission or wakes (`../pending.rs`, `../run_coordinator.rs`), permission or guardrail decisions (`../../tools`, `../../process`), subagent launch (`../orchestration`), provider wire formats (`apps/ai`) or model and credential resolution (`../../resources/model`).

## Layout

| Path | Responsibility |
| --- | --- |
| `mod.rs` | `Services`, `Local`, the drain and Step loop, fallback and recovery. Large; extract a sibling before adding another concern. |
| `messages.rs`, `compaction.rs` | Lowers history to model messages and replays provider state; runner side of compaction. |
| `planning.rs`, `failure.rs`, `guidance.rs`, `answer.rs`, `answer/delivery.rs` | Read the current task, match failed tool receipts, keep guidance in place and check the draft and its delivery claims before Step settlement. |
| `success.rs`, `success/` | Observe named local checks with the bounded Harness checkpoint. Publish only against the matching final completion receipt and current consent; never store raw inputs here. |
| `composition.md` | Stable, provider-independent guidance for optional native `ycoding-ui` v2 views in selectable agents' replies ([contract](../../../../../specs/ycoding-ui.md)); its examples must compile without issues. Views and recorded context are data, not tools or authority. |
| `publisher.rs`, `publication.rs`, `notifier.rs`, `traffic.rs` | Durable and live event publication, filtering of tool traffic in streamed prose, MCP notifier. |
| `ingress.rs`, `stall.rs`, `title.rs`, `helper.rs` | Slash command and shell admission, stall clocks, title task, helper-model streams. |
| `antigravity.rs`, `auth_refresh.rs` | Antigravity ACP CLI selection and launch context; credential refresh retry. |
| `react.rs`, `unfinished_ending.rs`, `max_steps.rs`, `harness_hooks.rs`, `diagnostics.rs` | Step decision, unfinished-ending detection, step-limit prompts, Harness² hooks, context diagnostics. |

## Rules

- Each physical attempt makes one `services.executor.stream(request)` call; retries, compaction recovery and configured fallback add attempts inside the same Step.
- Everything the runner needs arrives in `Services`. Do not read ambient configuration, environment variables or process-global state here.
- The runner dispatches every tool except provider-executed parts and downstream CLI inner-loop actions (ACP), and a tool asks `LeafPolicy` first. Update the route table in [who performs inference](../../../../../docs/architecture.md#who-performs-inference-and-who-runs-tools) when a route changes.
- Model fallback is skipped for recovery Steps, model overrides, Antigravity CLI (`acp`) selections, managed Claude Code ACP selections, and named Anthropic profiles that match no saved credential (Anthropic API keys keep normal fallback). Subscription primaries (OpenAI Codex OAuth, Claude Code OAuth/ACP, Grok OAuth, Antigravity ACP) skip fallback candidates that resolve to paid API-key routes. A standalone runner (`Local::standalone`) never falls back, takes no attachments and runs no stall watchdog.
- Parked downstream ACP runs are closed gracefully via `Local::shutdown`, `Local::prune_idle_acp`, and `Local::retire_session` (on Session deletion, archival, revert commit, idle sweep, and runtime shutdown).
- For the Codex route the runner adds the latest user message ID to `prepared.current_input_ids`; `apps/ai` derives HTTP turn state from it. A synthetic update (TeamView, skill, shell result) must never replace that ID ([provider rules](../../../../../AGENTS.md#providers-and-usage)).
- Interrupted work settles through `../execution/interrupted.rs`; never replay a provider attempt or tool call.
- A rejected draft is not a completed answer. Keep it in history without replaying it, permit one correction, and forbid tool use for presentation-only repairs. A named check needs its own current local result.

## Changing it

1. Add the failing case to the matching target below, with `tests/session_support/` and `tests/session_flow_support/` helpers and a loopback or stub executor.
2. A change to history assembly or request encoding extends `tests/prompt_prefix_stability.rs`; a Codex turn-state change extends `tests/provider_selection.rs` and the `apps/ai` gate.
3. Keep the change in the narrowest sibling; touch `mod.rs` only for loop control.

## Checks

```sh
cargo test --locked -p ycoding-core --test session_runner_integration --test session_runner_fallback --test session_runner_auth_refresh
cargo test --locked -p ycoding-core --test session_step_lifecycle --test session_react --test session_compaction_runner
cargo test --locked -p ycoding-core --test prompt_prefix_stability --test provider_selection
cargo test --locked -p ycoding-core --lib session::runner::answer
cargo test --locked -p ycoding-core --test acp_runner --test antigravity_runner_contract   # ACP routes
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-core --all-targets -- -D warnings
```
