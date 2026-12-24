# Config guide

Runtime configuration for a Location: global roots, layered JSONC documents, variable substitution, schema validation with recovery, and the guarded writers for provider, MCP and autonomy settings. It must never fail open: an invalid security-relevant value becomes a denial, not a default allow.

## Owns

- `Roots` (global config, data, cache, state, tmp, bin, log, repos) first-run seeding of the config directory, and the `config update` and `restore` of shipped texts (`shipped.rs`). Startup adds only missing mandatory files and never changes an existing one.
- `Configuration`: ordered `Entry` documents, `values(key)` and `latest(key)` access, reload, and typed accessors for a few scalar settings.
- Validation and recovery in `validation.rs`, `{env:}` and `{file:}` substitution in `variable.rs`.
- Writers for provider, MCP, autonomy, Dots, coordination, live-control and agent settings (`agent_settings.rs`, `operations.rs`, `autonomy.rs`, `native_dots.rs`, `coordination.rs`, `account_connectors.rs`, `live_control.rs`).
- Standalone-Session capability decoding (`standalone.rs`) and the capability toggles (`capabilities.rs`).

Not here: JSONC parsing itself (`ycoding-jsonc`, `apps/jsonc`), per-domain interpretation of a section (each domain reads its own key, for example `../../session/harness_config.rs`), and the TUI's `cli.json`.

## Layout

| Path | Responsibility |
| --- | --- |
| `mod.rs` | `Configuration`, `LoadOptions`, `Entry`, `Source`, `Error`, `substitute`, `decode_document`, `anthropic_route` |
| `roots.rs` | `Roots::runtime`, `development`, `initialize`, seeding of missing files and the legacy directory move |
| `shipped.rs` | The shipped file list, per-file refresh rules, backups, atomic writes and restore |
| `validation.rs` | Field table (`Shape`, `Field`), unit-level dropping, `removed-keys` and fail-closed permission recovery |
| `variable.rs` | `{env:NAME}` and `{file:path}` substitution |
| `operations.rs` | `Target`, `Scope`, `MutationPolicy`, `write_provider`, `write_mcp` |
| `capabilities.rs` | `ConfigCapabilities`: instructions, skills, tools, MCP, plugins, home roots |
| `autonomy.rs`, `native_dots.rs`, `coordination.rs`, `account_connectors.rs` | Single-section decoders and writers |
| `agent_settings.rs` | Global-only read and write of `default_agent`, `capabilities.skills.enabled` and `memory.enabled`; refuses a key that `ycoding.jsonc` overrides |
| `live_control.rs` | Global-only read, write and reset of `live_control`; the decoder is `platform::interaction::planner::Settings` |
| `standalone.rs` | Configuration for standalone Sessions |
| `JSONC-LICENSE.txt` | License text for the JSONC scanner; listed in the root `NOTICE` |

## Rules

- Layer order is fixed: global `ycoding.json` then `.jsonc`, `YCODING_CONFIG`, project files from broad to near, `.ycoding` directories, well-known integration configuration, then `YCODING_CONFIG_CONTENT` ([configuration § precedence](../../../../../docs/configuration.md#runtime-configuration-discovery-and-precedence)). Do not add a layer without updating that page and `discovery_wellknown.rs`.
- Recovery is unit-scoped. A document that cannot be parsed or read, or refers to an unreadable file, is skipped whole and makes every tool ask until it is fixed ([unknown rules](../../../../../docs/configuration.md#unknown-rules)); a parsed one drops unknown or invalid units and records a `config.diagnostics` entry with a reason such as `removed-keys`. Permission rules fail closed (a readable action is denied on every resource; an unreadable ruleset denies everything), and an invalid `guardrails` value becomes `{ "enabled": true }`. Never turn a drop into a silent default that widens access.
- Whenever a key is removed from `validation.rs`, check every consumer of `config.diagnostics` (including `extension::Configuration::reject_obsolete`) and prove a full Location still boots with an upgraded config that still contains the removed key.
- A new top-level key must be added to the field table in `validation.rs`, or it is dropped as unknown. Add its decoder next to the owning domain, not in `mod.rs`.
- Writers are mutation-guarded: `MutationPolicy` decides whether a `Target` (scope `Global` or `Project`) or a frontend package may be written, and writes preserve comments and unrelated keys through `ycoding_jsonc::modify`. Do not rewrite a whole file.
- Secrets never live in configuration values read here; credentials go through `../credential`. Substituted values are not logged.
- Global directories come from `Roots` only (XDG variables, `YCODING_CONFIG_DIR`). Never build a `~/.config` or `~/.local/share` path elsewhere.
- `live_control` is read only from the global `ycoding.json` and `ycoding.jsonc` (`live_control.rs`), so a project file cannot choose a planner, widen visual sharing or turn off `local_only`.
- Native Dots settings are read only from the global `ycoding.json` and `ycoding.jsonc` (`native_dots.rs`), and a parse diagnostic there disables them; a project file must not be able to enable Dots ([native Dots](../../../../../specs/dots-native-connector.md)).
- Dependencies: `ycoding-jsonc`, `ycoding-schema`, `../discovery`, `../filesystem`, `../agent::{builtin,prompts}`, `../command`, `crate::session::generate`, `../model::family`, `crate::tools::builtin`, `crate::event_feed`.

## Changing it

1. Write the failing test first in `apps/core/tests/`: `apps/runtime/tests/launcher/config_update.rs` (startup seeding, `config update` and `restore`), `config_validation.rs` (field shapes, recovery), `config_loading.rs` (layer order, sources), `config_jsonc.rs` (parsing and edits), `config_ops.rs` (writers), plus the section-specific `config_dots.rs`, `config_coordination.rs`, `config_account_connectors.rs`, `autonomy_defaults.rs`, `session_harness_config.rs`.
2. Add the field to the table in `validation.rs`, the owning decoder, and the `ycoding-schema` type if the field is part of a public shape.
3. Update [`docs/configuration.md`](../../../../../docs/configuration.md#complete-top-level-runtime-fields) (field table, defaults, [rejected keys](../../../../../docs/configuration.md#rejected-configuration-keys), [reload](../../../../../docs/configuration.md#reload-behavior)). A change that removes a key adds it to the rejected list.

## Checks

- `cargo test --locked -p ycoding-core --test config_validation --test config_loading --test config_jsonc --test config_ops --test config_dots --test config_coordination --test config_account_connectors --test config_live_control --test discovery_wellknown`
- `cargo test --locked -p ycoding-core --lib resources::config::`
- `cargo test --locked -p ycoding-runtime --test launcher`
- `cargo fmt --all -- --check` and `cargo clippy --locked -p ycoding-core --all-targets -- -D warnings`.
