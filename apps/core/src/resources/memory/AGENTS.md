# Memory guide

The OKF v0.3 memory store: Markdown concepts with provenance, lifecycle, trash, indexes, graph export, first-use migration and the Experience type. It must never become a transcript extractor, a place that writes `verified` events for an agent, or a client-side ranker.

## Owns

- Reading, validating, writing, retiring, deleting and restoring concepts for the `repository` and `knowledge` scopes.
- Derived `index.md`, `log.md` and `graph.html` for each collection, and the recoverable `.trash/`.
- The memory search entry point that feeds the [retrieval engine](../recall/AGENTS.md).
- The one-time cutover of legacy roots to a published generation.

Not here: the `memory` tool and its permission and guardrail checks (`apps/core/src/tools/builtin/memory.rs`), automatic recall into a request (`apps/core/src/session/recall.rs`), and Harness² experience production (`apps/core/src/harness/memory.rs`).

## Layout

| Path | Responsibility |
| --- | --- |
| `mod.rs` | `Service`, `Scope`, `Limits`, `State`, `Error`, search and review entry points |
| `boundary.rs` | Typed tool actions, source validation and conflict checks for explicitly submitted findings |
| `okf.rs`, `schema.rs` | YAML parsing, OKF families, trust and freshness; the content-schema check and its pinned commit |
| `okf-v0.3-content.derived.schema.json` | Compiled-in derived schema, loaded by `schema.rs` |
| `format.rs`, `edit.rs` | `parse`, `sha256`, tokens, ID rules; byte-preserving frontmatter edits |
| `lifecycle.rs`, `bundle.rs` | Managed-write rules, supersede and retire, duplicates; bundle scan, indexes, log |
| `templates.rs`, `experience.rs` | Concept templates; the Experience shape and its writer checks |
| `search.rs`, `retrieval.rs`, `recall.rs`, `events.rs` | Shared collection generation, projection, candidate ranking, revision and tool-event lookups |
| `cutover.rs`, `reset.rs` | The fenced first-use migration; the internal reset |
| `graph.rs`, `page.html`, `generate-graph.py` | Graph export and its page template |
| `instructions.rs` | The `ycoding/workspace-memory` guidance block |
| `corpus.json`, `generate-format.mjs` | Parser corpus used by `tests/memory_oracle.rs` |

## Rules

- The OKF specification is normative; pages describe YCoding's use of it ([memory](../../../../../docs/memory.md#okf-in-one-page)). The only required key is `type`. Unknown keys and exact bytes (including a BOM) survive edits, and optional-field defects are reported, not rejected.
- `producer()` stamps `generated`; an agent never supplies `generated` or `verified`. A human `verified` actor is accepted only with `allowHumanActor`. Trust counts only events not older than `generated.at`. Keep these rules in `lifecycle.rs`.
- Writes are digest-fenced: replace, supersede, retire, delete, restore, purge and applied vacuum require the current digest, and a stale digest changes nothing. A committed mutation whose derived-file refresh fails reports warnings and is never replayed as a failed write.
- Memory is explicit. Nothing here extracts concepts from Session history, and compaction summaries are never written. An Experience body over 4096 bytes or with two or more speaker-labelled lines is rejected.
- Derived data (`index.md`, `log.md`, `graph.html`, the recall index under `<data>/recall/index/`) is rebuildable. Never treat it as source, and keep the recall index outside the bundle root (`search_at` rejects a cache path inside it).
- Collection locks (`.locks/collection.lock`), the cutover fence and atomic renames protect cooperating writers. Do not add a write path that skips them. The cutover runs once per memory base before the first read or write; a refusal leaves the old roots authoritative and fails mutations.
- Dependencies: `crate::resources::{recall, filesystem, discovery}`, `crate::regexp`, `yaml_rust2`, `ring`. No import of `crate::session` or `crate::tools`.
- `schema.rs` pins upstream commit `527e81aff55992be21507e97004286789126f88c`. Changing the pin or the derived schema means updating the spec reading, [memory § Content validation](../../../../../docs/memory.md#content-validation), and the skill-package copy that `tests/okf_conformance.rs` compares when it is installed.

## Changing it

1. Write the failing test first. Store behavior goes in `apps/core/tests/memory_store.rs`; write rules and OKF conformance in `memory_okf_write.rs` and `okf_conformance.rs` (the Appendix A fixture is `tests/fixtures/okf_appendix_a`); migration in `memory_cutover.rs` (legacy trash fixture `tests/fixtures/legacy-trash`); parser and graph parity in `memory_oracle.rs` and `memory_main_parity.rs`; the tool in `tool_memory.rs`; recall integration in `session_recall_boundary.rs`.
2. Put the change in the owning module above. A new tool action touches `boundary.rs`, `mod.rs` and `apps/core/src/tools/builtin/memory.rs` together.
3. Update [`docs/memory.md`](../../../../../docs/memory.md) (tool actions, [permission boundary](../../../../../docs/memory.md#permission-boundary), [migration](../../../../../docs/memory.md#migration-on-first-use)), the guidance text in `instructions.rs` if agent behavior changes, and `specs/cue-recall-engine.md` when the tool contract changes.
4. `corpus.json`, `page.html` and the schema JSON are checked-in assets. `generate-format.mjs` and `generate-graph.py` read `packages/core/src/memory/*.ts` from the `main` ref, which this workspace does not contain, so they cannot run here. Edit an asset only with the test that consumes it (`memory_oracle.rs` for `corpus.json`, `okf_conformance.rs` for the schema, `include_str!` in `graph.rs` for `page.html`).

## Checks

- `cargo test --locked -p ycoding-core --test memory_store --test memory_okf_write --test okf_conformance --test memory_cutover --test memory_oracle --test memory_main_parity --test tool_memory --test session_recall_boundary`
- `cargo test --locked -p ycoding-core --lib resources::memory::` for the in-file tests.
- `cargo fmt --all -- --check` and `cargo clippy --locked -p ycoding-core --all-targets -- -D warnings`.
