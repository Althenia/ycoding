# Resources guide

Location-scoped resource services of `ycoding-core`: configuration, discovery of repository and global resources, the provider and model catalog, credentials and sign-in, MCP clients, skills, agents, commands, references, instructions, memory and recall. It must never become a place that executes Session work or holds Session state; Session execution lives in `apps/core/src/session`.

## Owns

- Reading and validating configuration, discovering `.ycoding` resources, and exposing each domain as a `Service` or snapshot that a Location composes.
- Credentials, OAuth and device sign-in flows, the model catalog, route resolution and provider quota.
- MCP client connections, skill and instruction catalogs, OKF memory and the retrieval engine.
- Downstream ACP provider hosts and the private `ycoding` MCP bridge types.

Not here: who may use a resource (permissions and guardrails: `apps/core/src/tools/policy`, `apps/core/src/process/guardrails`), the request that carries it (`apps/core/src/session`), provider wire encoding (`apps/ai`), and storage engines (`apps/store`).

## Layout

| Path | Responsibility |
| --- | --- |
| `config/` | JSONC loading, layer precedence, schema validation, `Roots`, provider and MCP writes |
| `discovery/` | Frontmatter parsing, file scan, repository sources, `.well-known` configuration |
| `agent/`, `command/`, `skill/`, `reference/`, `instruction_discovery/` | The authored-resource domains and their built-in assets |
| `catalog/`, `model/`, `picker.rs` | Provider and model catalog, route resolution, quota, OpenAI picker filtering and typed speed metadata |
| `auth/`, `credential/` | Sign-in flows per provider, the credential service and profile bindings |
| `mcp/`, `provider_mcp*`, `downstream/`, `acp/` | MCP clients and OAuth; the private MCP server; ACP provider hosts |
| `memory/`, `recall/` | OKF bundles and the Tantivy and embedding retrieval engine |
| `decision/` | The `decision` tool's judgment service and TOON codec |
| `account_connectors/`, `attachment_store/`, `tool_output_store/`, `image/` | Connector libraries, managed attachment bytes, output retention, image transforms |
| `filesystem.rs`, `staging.rs`, `domain_state.rs`, `frontend_package.rs`, `generate.rs` | Safe writes, `.imports` and `.catalog-writes` staging, an atomically swapped snapshot cell, TUI package install, one-shot generation |

## Rules

- Dependencies point inward: this folder imports `ycoding-ai`, `ycoding-schema`, `ycoding-store` and `ycoding-jsonc`, plus `crate::platform`, `crate::event_feed` and, for a few domains, `crate::tools` and `crate::process`. Do not add an import of `crate::session` runner internals to a resource domain; pass data in.
- Services that publish changes hold an `EventSource` and are bound to a feed by the Location. Emit change events only after the state they describe is installed.
- Credentials never leave `credential::Info` as plain text. `Debug` and `Display` are redacted; keep secrets in `ycoding_store::resources::Secret` and out of logs, errors and events.
- Configuration is lossy on purpose: an unparsable document is skipped whole, a parsed document drops invalid units with a `config.diagnostics` entry, and invalid permission rules fail closed. Keep that behavior when adding a field, and register the field in `config/validation.rs`.
- Discovery order and override rules are one contract: see [repository resources](../../../../docs/repository-resources.md#discovery-boundaries-and-priority). A later source overrides an earlier one with the same ID; do not add a domain-specific order.
- Memory mutations go through `filesystem.rs` (root-confined removes, moves and reads). The catalog cache and the attachment store stage writes through `staging.rs` (`.catalog-writes` and `.imports` directories, mode `0700` on Unix). Follow the helper that the domain already uses.
- Text and bytes embedded with `include_str!` (built-in agents, prompts, skills, commands) are product assets; edit the file, not a copy in code.
- `memory/corpus.json`, `discovery/frontmatter-corpus.json` and `image/corpus.json` are oracle corpora with generator scripts beside them (`generate-format.mjs`, `generate-frontmatter.mjs`, `generate.mjs`). The scripts read reference implementations that are not in this workspace; change a corpus only together with the test that consumes it.
- Per-domain rules are in the nested guides: [memory](./memory/AGENTS.md), [recall](./recall/AGENTS.md), [model](./model/AGENTS.md), [acp](./acp/AGENTS.md), [skill](./skill/AGENTS.md), [mcp](./mcp/AGENTS.md), [catalog](./catalog/AGENTS.md), [config](./config/AGENTS.md), [auth](./auth/AGENTS.md), [decision](./decision/AGENTS.md), [agent](./agent/AGENTS.md).

## Changing it

1. Find the domain in the table, change its service, and update every caller in `apps/core/src/session`, `apps/core/src/tools` and `apps/runtime/src` that reads the changed type.
2. Add the failing test first in `apps/core/tests/<domain>_*.rs` (for example `config_validation.rs`, `discovery_files.rs`, `credential_store.rs`, `catalog_parity.rs`). Unit tests may sit in a `#[cfg(test)]` module next to the code.
3. A change to a public shape or event is a contract change: update `apps/schema`, the matching `specs/` page and the TypeScript bindings in the same change.
4. Update the owning page: [configuration](../../../../docs/configuration.md), [repository resources](../../../../docs/repository-resources.md), [memory](../../../../docs/memory.md), [Cue & Recall](../../../../docs/cue-retrieval.md) or [guardrails and provider usage](../../../../docs/guardrails-and-provider-usage.md).

## Checks

- `cargo test --locked -p ycoding-core --test <file>` for the files named in the domain guide, `cargo test --locked -p ycoding-core --lib resources::<domain>::` for in-file tests.
- `cargo fmt --all -- --check` and `cargo clippy --locked -p ycoding-core --all-targets -- -D warnings`.
- `ycoding-core` auto-registers every `apps/core/tests/*.rs` file as its own target; helper code goes in a subdirectory. Run `python3 script/rust-workspace-check.py` after a dependency or test-layout change and `bun run check:rust-notices` after a dependency or bundled-license change.
- Several MCP tests run `bun` fixtures; they need Bun on `PATH` (see the [mcp guide](./mcp/AGENTS.md)).
