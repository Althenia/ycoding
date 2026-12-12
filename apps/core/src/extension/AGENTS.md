# Extension guide

`extension` hosts trusted process extensions and Rust plugin declarations: it launches configured executables, speaks the framed Protobuf extension protocol over stdio, and registers their tools, providers and language routes under host-granted scopes. It must never run an extension with more authority than its grant, nor expose one through the application Protocol.

## Owns

- `Extension`, `Configuration`, `Host` and `SessionHost` (`supervisor.rs`): launch policy, supervision, revisions, generations, replacement and shutdown.
- The wire codec and generated v6 types (`wire.rs`, `mod.rs`); the descriptor is `protocol/ycoding/extension/v6/extension.proto`.
- Capability families, provider and language routes, Session hooks, schema checks, plugin built-ins, and Rust plugin declaration and initialization (`rust_plugin.rs`, `rust_plugin/`).

It does not own the application Protocol (`protocol/ycoding/v5`), tool permission checks (`../tools`), configuration discovery (`../resources/config`) or the Harness² approval store (`../harness/approvals.rs`).

## Layout

| Path | Responsibility |
| --- | --- |
| `supervisor.rs`, `activation.rs`, `reload.rs`, `parent.rs` | Host, launch, tool and family grants; Location activation, reload replacement, parent ownership. |
| `wire.rs`, `mod.rs` | Frame encode and decode; `v6` bindings included from `OUT_DIR`. |
| `families.rs`, `capabilities.rs`, `schema.rs` | Resource families, tool names per capability, JSON Schema checks. |
| `provider.rs`, `language.rs`, `context.rs`, `session.rs` | Process-provided providers and language attempts, Session hooks and services. |
| `plugin.rs`, `rust_plugin.rs`, `rust_plugin/` | Plugin operations and built-ins; Rust plugin declaration, load order, Linux initializer. |

## Rules

- Extensions are trusted executables with ambient operating-system authority and are not sandboxed. `Configuration::validate` rejects JS and TS executables and Node, Bun, npm and npx launchers.
- `Configuration::reject_obsolete` rejects only obsolete JS/TS/npm plugin and provider declarations (`$.plugin`, `$.npm`, `$.provider`, `$.providers.*`). Never reject unrelated fail-closed `removed-keys` diagnostics (such as `$.guardrails` or `$.permissions`), or upgraded user configs will fail Location boot.
- A launch needs a matching `extension.launch` or family-grant rule; `deny` and `ask` fail closed. Revision 6 and process generations fence registrations and calls. Replacement stops intake, drains or cancels calls, revokes registrations, then closes the child; uncertain effects never replay.
- Diagnostics keep enum categories only: no stderr and no request payloads.
- `build.rs` generates the extension bindings without importing the application Protocol or changing its digest. Edit the `.proto` and the host together; never hand-edit generated output.
- A Rust plugin has no tools, hooks or configuration at runtime. Initialization runs once under Bubblewrap on Linux only and needs a Harness² approval for the identity and binary hash; this is not a shell sandbox.

## Changing it

1. Add the failing case to `tests/extension_<area>.rs`; `tests/extension_child.py` and `tests/extension_contract_support/` provide the fixture child.
2. A message or field change edits `extension.proto`, then `wire.rs` and the supervisor; keep `tests/extension_wire.rs` and `tests/extension_contract.rs` green.
3. Update the core README [Process extensions](../../README.md#process-extensions) section, [repository resources](../../../../docs/repository-resources.md) for configuration and [specs/plugin-mcp.md](../../../../specs/plugin-mcp.md) when MCP access changes.

## Checks

```sh
cargo test --locked -p ycoding-core --test extension_wire --test extension_contract --test extension_process --test extension_activation
cargo test --locked -p ycoding-core --test extension_families --test extension_session --test extension_reload --test extension_providers --test extension_language
cargo test --locked -p ycoding-core --test plugin_host --test plugin_configuration --test rust_plugin_declaration --test external_tools
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-core --all-targets -- -D warnings
```
