# LSP guide

`lsp` runs language server processes for a Location and speaks the Language Server Protocol to them. It must never write a file or start a process without the caller's permission checks; the `lsp` tool (`../tools/builtin/lsp.rs`) owns those checks.

## Owns

- The server catalog and `lsp` configuration resolution (`catalog.rs`): built-in servers, overrides, origins, root discovery, executable lookup, language IDs.
- The process-wide service (`service.rs`): one slot per Location, root, server ID, execution mode and launch fingerprint; the server cap, start and crash backoff, restart budget, status and shutdown.
- One running server (`server.rs`): sandboxed launch, initialize, document sync, diagnostics cache, readiness and progress, server-to-client requests.
- JSON-RPC framing (`transport.rs`, `client.rs`), requests (`ops.rs`), result rendering (`render.rs`), workspace edit planning (`edit.rs`), position conversion (`position.rs`), URI and path mapping (`uri.rs`).

It does not own permission or guardrail decisions, the tool contract, or the `lsp.updated` event shape (`apps/schema`); `apps/runtime/src/production` builds the service and passes the notifier.

## Layout

| Path | Responsibility |
| --- | --- |
| `catalog.rs` | `Catalog`, `ServerSpec`, `Origin`, `resolve`, `find_root`, `locate`, `language_id`. |
| `service.rs` | `Service`, `Scope`, `Candidate`, `plan`, `acquire`, `status`, `reset`, `close_location`, `shutdown`. |
| `server.rs` | `Server::start`, document sync (`Turn`), diagnostics, leases, capability names. |
| `ops.rs`, `render.rs`, `edit.rs` | Requests per action, tool-facing text and structured results, workspace edit validation. |
| `transport.rs`, `client.rs`, `position.rs`, `uri.rs` | Wire framing, request tracking, 1-based to server position encoding, `file://` URIs. |

## Rules

- Start a server only after `lsp_server` passes for its `<origin>:<command line>` resource, and launch it through `sandbox::prepare_with_restrictions` under the Session's execution mode. A server that cannot be confined does not start.
- Keep every process bounded: the server cap, 128 open documents and 64 MiB of open text per server, 4 MiB per document. Never block a `compio` worker; use `exec::spawn` and `exec::spawn_blocking`.
- A crash never restarts a server eagerly. The next call starts it after the backoff, and the fourth crash in five minutes disables it until `restart` or the Location closes.
- Apply edits only through the tool's `EditApplier`, which re-runs the `edit`, `external_directory` and `file_mutation` checks. Server-initiated `workspace/applyEdit` uses the same path.
- Tool coordinates are 1-based lines and Unicode-scalar columns; convert at the boundary and take the encoding from the server's negotiated `positionEncoding`.
- Log server ID, root, pid and a fixed reason only. Never log document text or server stderr beyond 400 characters.

## Changing it

1. Add the failing case to the `#[cfg(test)]` module in the owning file, or `tests/tool_lsp.rs` for tool behavior; fake the server with a scripted stdio process only.
2. A new built-in server adds its `builtin(...)` entry, extension and root markers, and updates [configuration](../../../../docs/configuration.md#formatter-lsp-attachment-and-output-settings).
3. A behavior change updates [runtime](../../../../docs/runtime.md#language-servers) and the [OKF concept](../../../../docs/okf/language-servers.md).

`tests/lsp_service.rs` is a `harness = false` test: the binary re-executes itself as a fake language server when `YCODING_FAKE_LSP` is set, and runs the suite otherwise. It also runs a real `clangd` check when `clangd` is on `PATH`.

## Checks

```sh
cargo test --locked -p ycoding-core --lib lsp::
cargo test --locked -p ycoding-core --test lsp_service --test tool_write --test tool_edit --test tool_patch
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-core --all-targets -- -D warnings
```
