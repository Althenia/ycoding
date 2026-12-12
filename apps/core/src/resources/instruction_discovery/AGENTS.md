# Instruction discovery guide

Discovery and rendering of ambient `AGENTS.md` instructions: the global file and each project file from the Location directory up to the project root. It must never truncate silently or hide a read failure; an oversized file is replaced by an explicit omission notice, and an unreadable file keeps the previous value.

## Owns

- `discover`: the global `<config>/AGENTS.md` and the ordered project files, de-duplicated by resolved path.
- `observe` and `observe_with_capabilities`: `Observation::{Available, Removed, Unavailable}`, honoring `capabilities.instructions` (`global`, `project`, `exclude`).
- `render_content` and `Observation::render`: the `Instructions from: <path>` text, the omission notice (bytes, source, SHA-256), and the replace and removal messages.

Not here: injection of nested `AGENTS.md` files after a `read` (`apps/core/src/tools/builtin/read.rs` and `apps/core/src/session`), the durable instruction state and epochs (`apps/core/src/session/instruction_*.rs`), and skill, MCP and reference guidance blocks (`../skill/instructions.rs`, `../mcp/instructions.rs`, `../reference/instructions.rs`).

## Rules

- Order is global first, then the project file nearest the Location directory, then broader ones up to and including the project root. A Location outside the project root gets only the global file.
- `DEFAULT_MAX_BYTES` is 50 KiB and `MAX_MAX_BYTES` is 1 MiB. A larger file is never cut mid-text: the notice tells the model to load sections with `read`.
- `Unavailable` must leave the previously observed value in force (`Observation::value`); only a successful empty observation is `Removed`.
- The key `core/instructions` and the replace and removal sentences are model-visible and part of the stable prefix tests. Change them only with those tests.
- This module reads files only. It must not follow a path outside what `discovery::resolve` returns, and it takes no Session input.
- Dependencies: `../discovery`, `../config::capabilities`. Nothing from `crate::session` or `crate::tools`.

## Changing it

1. Write the failing test first in `apps/core/tests/instruction_parity.rs` (discovery, order, limits, rendering), `read_instructions.rs` (nested injection) or `session_system_prompt.rs` and `session_runner_integration.rs` (assembly and updates).
2. Update [`docs/repository-resources.md`](../../../../../docs/repository-resources.md#instructions-and-agentsmd) and, for new capability switches, [`docs/configuration.md`](../../../../../docs/configuration.md#capability-toggles).

## Checks

- `cargo test --locked -p ycoding-core --test instruction_parity --test read_instructions --test session_system_prompt --test instruction_guidance`
- `cargo fmt --all -- --check` and `cargo clippy --locked -p ycoding-core --all-targets -- -D warnings`.
