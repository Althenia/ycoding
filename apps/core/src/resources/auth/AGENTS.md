# Auth guide

Provider sign-in: API-key login, browser OAuth with PKCE, device and code flows, enrollment, per-provider adapters (Claude Code, Antigravity, Grok), the integration registry and the local callback page. It must never expose a secret: tokens, API keys, verifiers and refresh tokens pass only into `credential::Service` as `Secret` values.

## Owns

- `Client` and the attempt types (`BrowserAttempt`, `DeviceAttempt`, `CodeAttempt`, `ManualAttempt`): starting, polling and completing a flow.
- `integration.rs`: the `Registry` of integrations, their authorization methods, well-known entries and the credential profile each one writes.
- Claude Code credentials (`claude.rs`, `claude/`): managed profile directories, keychain access, CLI preflight, the SDK and ACP adapter.
- The success and error pages shown by the loopback callback (`page.rs`).

Not here: credential storage, profiles and refresh coordination (`../credential/`), provider routes (`../model/`), the ACP process host (`../acp/`), and MCP OAuth (`../mcp/oauth.rs`).

## Layout

| Path | Responsibility |
| --- | --- |
| `mod.rs` | `Client`, flow types, `Status`, `Poll`, PKCE and random helpers, token refresh on a rejected credential |
| `integration.rs` | `Registry`, `Authorization`, `OAuthImplementation`, `Draft` |
| `builtin.rs` | The built-in integration table |
| `claude.rs` | Profile directory, `Route` (`OAuth` default, `Acp`), `Keychain`, `Store`, enrollment, `managed_secret` |
| `claude/cli.rs`, `claude/adapter.rs`, `claude/sdk.rs`, `claude/stream.rs` | CLI probe; ACP adapter; the `claude-agent` SDK route and its package ID; stream decoding |
| `antigravity.rs` | Antigravity OAuth flow implementation |
| `grok.rs` | Grok subscription device flow: pinned issuer discovery, polling, refresh and revocation |
| `page.rs` | HTML for the callback result |

## Rules

- Every flow uses a fresh random `state` and PKCE verifier; check the returned `state` before exchanging a code. Do not log a URL that contains a code or token.
- Secrets leave this folder only as `ycoding_store::resources::Secret` stored through `credential::Service`. `Debug` and `Display` of credential types are redacted; keep it that way for every new type that holds a token.
- A credential a provider rejects goes through `Client::refresh_rejected`, which re-reads the stored account first; do not add a second refresh path in a provider module ([provider profiles](../../../../../specs/provider-profiles.md)).
- A managed Claude profile directory is named by `claude::profile_name` (slug of the credential label) and each profile owns one directory. The registry hands `Profile { label, taken }` to `authorize`, and the integration's `Managed` hook (`Draft::managed`) discards a source that no credential references after `remove`, a reconnect or replacement in `settle`, and a failed persist; `Enrollment` removes a directory it created unless the login completes.
- Claude Code credentials live in a managed profile directory (`claude.rs`); on macOS the `security` keychain is read and updated through the `Keychain` trait. YCoding does not export them. The CLI probe is bounded by a 15 second timeout and 8192 bytes of output.
- Callback listeners bind loopback only (`localhost` or `127.0.0.1`).
- Dependencies: `../credential`, `../discovery::wellknown`, `../model`, `../catalog::{field,models_dev}`, `crate::event_feed`, `crate::platform::process`. Do not import `crate::session`.
- The Claude tool-schema tests embed `apps/core/src/tools/builtin/*.tool.json`; renaming one of those files breaks `claude/sdk_recovery_tests.rs`.

## Changing it

1. Write the failing test first in `apps/core/tests/`: generic flows in `auth_flows.rs` and `auth_parity.rs`; managed Claude profiles in `auth_managed.rs`, `claude_code.rs` and `integration_managed_profiles.rs`; the page in `auth_page.rs`; refresh and reconnect in `credential_refresh_reconnect.rs`; profile binding in `credential_profiles.rs`, `credential_session.rs`, `credential_kind.rs`.
2. A new provider flow adds a module here, an entry in `builtin.rs`, a catalog entry and a route ([catalog](../catalog/AGENTS.md), [model](../model/AGENTS.md)).
3. Update [`docs/configuration.md`](../../../../../docs/configuration.md#provider-profiles) (profiles, connection state, key replacement) and `specs/provider-profiles.md` when binding or inheritance changes.

## Checks

- `cargo test --locked -p ycoding-core --test auth_flows --test auth_parity --test auth_managed --test integration_managed_profiles --test auth_page --test credential_profiles --test credential_refresh_reconnect --test claude_code`
- `cargo test --locked -p ycoding-core --lib resources::auth::`
- `cargo fmt --all -- --check` and `cargo clippy --locked -p ycoding-core --all-targets -- -D warnings`.
