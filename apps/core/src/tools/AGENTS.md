# Tools guide

`tools` is the registry of everything a model can call: built-in tools, MCP and plugin tools, the Code Mode `execute` interpreter, and the per-call policy handle. It must never run a side effect before its permission and guardrail checks pass.

## Owns

- The `Tool` trait and `Registry` (`registry/`), tool-call materialization and output storage (`materialization/`), external tool invocations (`external.rs`).
- Built-in tools and their definitions (`builtin/`): `shell`, `edit`, `patch`, `read`, `webfetch`, `websearch`, `memory`, `subagent*`, `project`, `goal`, `session_control`, `question`, `todowrite`, `task_complete`, `skill`, `worktree`, `lsp`, `interaction`, `image_gen`, `video_gen`. The separate `browser` and `computer` adapters are not registered in the production agent catalog.
- Code Mode, an in-process interpreter exposing the Session's tools through `execute` (`code_mode/`), and the policy services (`policy/`, see its [guide](./policy/AGENTS.md)).

It does not own shell, filesystem, PTY or browser effects (`../platform`), guardrail classification (`../process`) or Session execution (`../session`); the runner records `session.tool.success` or `session.tool.failed`.

## Layout

| Path | Responsibility |
| --- | --- |
| `registry/` | `Tool` trait (`definition`, `permission`, `settle`, `external_support`), `Registry`, dynamic tools. |
| `context/` | `Context` for a call and `LeafPolicy` (`assert`, `reserve`, `admit`). |
| `builtin/*.rs`, `*.tool.json` | One module per tool; a `.tool.json` file is the model-visible definition loaded with `include_str!`. `websearch.rs` builds its definition in Rust. |
| `builtin/antigravity*` | Antigravity CLI (`acp`) catalog, subscription checks, and launch settings. |
| `builtin/image_gen/` | Select a subscription, authorize ordered sources, verify and deliver one managed original. Saving never starts a provider. |
| `builtin/video_gen/` | Session jobs, Flow transfers, verification, private artifact reads, recovery and retirement. Persist submission intent before Generate. Never resubmit on resume. |
| `code_mode/` | Parser, evaluator, standard library, OpenAPI tools, RegExp bridge. |
| `materialization/`, `external.rs` | Before and after hooks, oversized output storage, external invocations. |

## Rules

- A tool calls `LeafPolicy::assert` for its permission action before it computes or applies a change, asks `external_directory` first for a target outside the Location, and calls `LeafPolicy::reserve` before the effect. `Tool::permission()` must equal the action it asserts. See [Trace: a tool approval](../../../../docs/architecture.md#trace-a-tool-approval).
- Code Mode discovery and invocation use the same Session policy as direct calls. A Project coordinator's tool list has no `edit`, `write` or `patch`.
- The `subagent` tool never gains a synchronous child-result path.
- `.tool.json` files came from `builtin/session_contracts.ts`, which needs a TypeScript source checkout that is not in this repository. Edit a definition and its Rust decoder together.
- `websearch` is a local tool backed by Exa or Parallel, pinned by `websearch_provider` or `YCODING_WEBSEARCH_PROVIDER`. The Exa route calls the hosted `web_search_advanced_exa` tool with Dynamic Highlights and `enableHighlights`. `type` is `auto` or `lite`; `lite` rejects `contextMaxCharacters` and `maxAgeHours` before any request. `EXA_API_KEY` goes in the `x-api-key` header, never the URL, and an MCP result flagged `isError` fails the call. Parallel ignores the Exa-only controls. The user-facing text is in [configuration](../../../../docs/configuration.md).

## Changing it

1. Add the failing case to `tests/tool_<name>.rs` (or `tool_registry.rs`, `code_mode_*.rs`); `tests/tool_fixture.rs` has helpers. Fake the network peer only.
2. A new tool adds `builtin/<name>.rs` and, if static, `<name>.tool.json`, registers in `apps/runtime/src/production/tools.rs` (standalone registry: `production/standalone.rs`) and documents its permission action in `docs/configuration.md`.
3. A tool-definition change that reaches a provider request extends `tests/prompt_prefix_stability.rs` ([root rule](../../../../AGENTS.md#providers-and-usage)).
4. Update the [Tool authority](../../README.md#tool-authority), [Code Mode](../../README.md#code-mode) and [Tool invocation](../../README.md#tool-invocation-and-materialization) README sections.

## Checks

```sh
cargo test --locked -p ycoding-core --test tool_registry --test tool_flow --test tool_materialization --test project_tool_visibility
cargo test --locked -p ycoding-core --test tool_websearch --test tool_webfetch --test tool_shell   # and the test for the tool you changed
cargo test --locked -p ycoding-core --test code_mode_host --test code_mode_policy --test code_mode_program
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-core --all-targets -- -D warnings
```
