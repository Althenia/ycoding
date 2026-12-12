# Native executor guide

`native-executor` is a local app-server that speaks the Codex app-server JSON-RPC protocol and translates it to v5 operations on an already running YCoding runtime. It must never run a model, start a runtime, grant authority from a message, or hold Session state beyond its connection.

## Owns

- The `native-executor` binary: `[app-server] --registration PATH --workspace DIRECTORY [--listen stdio://|unix://ABSOLUTE_PATH]` (`src/main.rs`).
- Newline-delimited JSON-RPC framing without a `jsonrpc` header, request routing, cancellation and per-connection subscriptions.
- The mapping from thread, turn, item, decision and MCP requests to native operations, and from native events back to app-server notifications.

It does not own the native connection (`apps/client`), operation semantics (`apps/runtime`, `apps/core`), or the hosted Dot path, which uses the Dots executor instead ([Dot integration](../../docs/executor-bridge.md#dot-integration)).

## Layout

| Path | Responsibility |
| --- | --- |
| `src/main.rs` | Argument parsing, `stdio://` and private Unix socket listeners (directory mode `0700`, same-owner peer check) |
| `src/lib.rs` | `Fault` (JSON-RPC error codes) and the `Runtime` trait through which every handler calls the runtime |
| `src/native.rs` | `Native`, the `Runtime` implementation over `ycoding_client::Client` and a runtime registration |
| `src/server.rs` | The JSON-RPC loop and method dispatch |
| `src/wire.rs` | Request and response shapes, parameter validation |
| `src/lifecycle.rs`, `src/lifecycle/` | Thread and turn lifecycle (start, resume, read, list, archive, steer, interrupt); catalog, inventory and parent-child lineage |
| `src/projection.rs`, `src/projection/` | Native messages and events projected to turns and items; snapshots and child threads |
| `src/decisions.rs`, `src/decisions/` | Permission, guardrail, Question and Form requests, elicitation and settlement tracking |
| `src/feeds.rs` | Per-thread watches over native event streams and their updates |
| `tests/*.rs` | `transport`, `process`, `lifecycle`, `projection`, `decisions`, `native_app_server` |

The protocol behavior, including what is rejected, is specified in [Local app-server](../../docs/executor-bridge.md#local-app-server).

## Rules

- Normal dependencies are `ycoding-client`, `ycoding-crash` and `ycoding-schema`. The runtime, core, moq and protocol crates appear only as dev-dependencies for integration tests. Do not move them into `[dependencies]`. Async execution runs on `compio` (`#[compio::main]`) with runtime-neutral sync primitives and no direct `tokio` dependency.
- All runtime access goes through the `Runtime` trait so tests can substitute it. Never add a second path to storage or to a provider.
- Repeated native `session.snapshot` reads use the connection-owned conditional transcript cache. The app-server returns full projected history to JSON-RPC callers, never the internal segment manifest.
- Reject unsupported operations and settings with `Fault::unsupported` instead of ignoring them. Never synthesize Codex thread or turn identity the runtime did not record.
- A turn can be steered or interrupted only with its exact current turn ID. Resuming a thread never changes its model.
- Settle only the still-current decision on the live turn. Closing a card is not an answer; a decision whose outcome is unknown is not offered again.
- Unix sockets must live in a private directory owned by the caller, and only same-UID peers are served. Never add a network listener.
- Direct MCP calls run only against a bound Session, take the Location from stored placement, and are never retried after an uncertain start ([MCP section](../../docs/executor-bridge.md#local-app-server)).
- `main` installs the `ycoding-crash` panic hook first (component `native-executor`). It records only a fatal main-thread panic, once, and keeps the original panic report and exit behavior; never add panic text, paths or payloads to it ([crash records](../../docs/runtime.md#crash-records)).

## Changing it

1. Write the failing test first in the matching `tests/*.rs` file. `native_app_server.rs` runs a real runtime through `#[path]` includes of `apps/runtime/tests/support`; pure mapping changes belong in `projection.rs`, `lifecycle.rs` or `decisions.rs`.
2. Change `src/`. If a mapping needs a new native operation, add it in `protocol/ycoding/v5` and the runtime first.
3. Update `docs/executor-bridge.md` in the same change.

## Checks

```sh
cargo test --locked -p native-executor --test transport --test process --test lifecycle --test projection --test decisions
cargo test --locked -p native-executor --test native_app_server direct_mcp
cargo fmt --all -- --check
cargo clippy --locked -p native-executor --all-targets -- -D warnings
```

Run `python3 script/rust-workspace-check.py` when dependencies or the test layout change. The `--help` text of the binary, `native-executor --help`, lists the accepted flags.
