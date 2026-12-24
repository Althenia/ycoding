# Agent guide

The agent catalog and the built-in role assets: eight maintained primary and subagent roles, the hidden utility agents, and the shared prompt templates, plus the service that merges them with configured and Markdown agents. It must never grant authority through prompt text; permissions come from rules, and prompts only instruct.

## Owns

- `Service`: ordered agents, defaults, selection (`is_selectable`, `is_autocomplete_selectable`), `update` and `remove`.
- `builtin.rs`: the built-in catalog, their default permission rules and request settings, assembled from the prompt assets.
- `prompts.rs`: loading of `prompts/*.md` and `agents/*.md` (global root first, then the repository directory), validation of canonical files, and the seed tables.
- The assets: `agents/*.md` (roles and hidden helpers) and `prompts/{project,notice,main,child,standalone}.md`.

Not here: seeding and updating the user's prompt directory (`../config/roots.rs`, `../config/shipped.rs`), agent parsing from user Markdown (`../discovery/`), permission evaluation (`apps/core/src/tools/policy`), and helper-agent invocation (`../decision/`, `apps/core/src/session`).

## Layout

| Path | Responsibility |
| --- | --- |
| `mod.rs` | `Service`, `empty`, `is_utility`, selection helpers |
| `builtin.rs` | `catalog` and `catalog_with_repository`: built-in `agent::Info` values |
| `prompts.rs` | `load`, `role_document`, `SEEDS`, `ROLE_SEEDS`, `include_str!` constants |
| `agents/GSD.md`, `architech.md`, `god.md`, `yangi.md` | Selectable primary roles |
| `agents/occam.md`, `omoikane.md`, `wittgenstein.md`, `zeus.md` | Task subagent roles |
| `agents/compaction.md`, `title.md`, `prompt.md`, `prediction.md`, `goal.md`, `summary.md`, `btw.md` | Hidden helper and advisor agents |
| `agents/decision.md` | Advisory decision agent |
| `agents/auto.md` | Transcript question progression helper for Answers Auto |
| `prompts/*.md` | Shared templates assembled around a role body |

## Rules

- Assets are embedded with `include_str!` and seeded into the user's config directory when missing. A seeded file gets `builtin_role: true` added by `config/roots.rs`; that marker keeps the built-in composition, and an unmarked file with the same name is an ordinary agent. Do not add the marker to the asset files themselves. When a role or prompt text is copied from a config folder into an asset, copy the body and keep the asset's metadata.
- Removing a built-in role leaves seeded `builtin_role: true` files in existing user config directories; `resources/discovery/files.rs` skips any `agents/*.md` file marked `builtin_role: true` so retired roles never leak into the active agent catalog.
- Adding, renaming, or removing a role means changing four places together: the asset, `prompts.rs` (`ROLE_SEEDS` or the constant), `builtin.rs` (the catalog table), and the expected set in `tests/builtin_agents.rs`.
- The selectable primaries are `GSD`, `architech`, `god`, `yangi`; the default is `god`. The four subagent roles use the `general` subagent permission defaults. All eight allow `shell:*`; that is policy text for the role, not a sandbox ([guardrails page](../../../../../docs/guardrails-and-provider-usage.md#agent-and-subagent-permissions)). The hidden helper and evaluator agents are listed by `is_utility` and are not selectable.
- Prompt assembly order is fixed (primary: `project.md`, role body, `notice.md`, `main.md`; subagent: `project.md`, role body, `child.md`; standalone adds `standalone.md`). Prompt-cache stability depends on stable prefixes, so avoid volatile text (dates, paths, counters) in these assets.
- A canonical file's optional `id` must equal its filename stem and `description` must be nonempty; `parse_prompt` enforces it.
- The `decision` and helper prompts are compared with fixtures in `tests/fixtures/*-json-prompt.md`; change the asset and the fixture together.
- Dependencies: `../discovery`, `../config::Roots`, `crate::event_feed`. No import of `crate::session`.

## Changing it

1. Write the failing test first: `apps/core/tests/builtin_agents.rs` (fields, full prompts, permission order, seeding), `agent_parity.rs` (configured and Markdown agents), `agent_retrieval_guidance.rs`, `session_system_prompt.rs` for assembly, and `instruction_guidance.rs` where guidance blocks change.
2. Edit the asset or table, update the fixtures it is compared with, and update [`docs/runtime.md`](../../../../../docs/runtime.md#built-in-agents) and [`docs/repository-resources.md`](../../../../../docs/repository-resources.md#built-in-role-prompts) in the same change.

## Checks

- `cargo test --locked -p ycoding-core --test builtin_agents --test agent_parity --test agent_retrieval_guidance --test session_system_prompt --test config_loading`
- `cargo fmt --all -- --check` and `cargo clippy --locked -p ycoding-core --all-targets -- -D warnings`.
