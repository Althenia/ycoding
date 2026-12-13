# Skill guide

The skill catalog: discovery of `SKILL.md` directories from every source, validation against the Agent Skills format, built-in skills, pulled catalogs, and the guidance block that lists skills to the model. It must never run a skill or grant a permission; a skill is text that the `skill` tool loads after a permission check.

## Owns

- Source ordering and override by skill ID, the `Info` records, change detection and the revision counter.
- The format rules (`spec.rs`), the projection to a recall `Document` (`document.rs`), and remote catalog pulls (`discovery.rs`).
- The five bundled skills and the `report` diagnostics snapshot appended at registration.

Not here: Session activation, cues and status (`apps/core/src/session/skill.rs`, `apps/core/src/session/activation.rs`), the `skill` tool (`apps/core/src/tools/builtin/skill.rs`), MCP-served skills (`../mcp/skills.rs`), and ranking (`../recall/`).

## Layout

| Path | Responsibility |
| --- | --- |
| `mod.rs` | `Service`: sources, records, `configure`, `settle_builtins`, `available`, `scope`, `from_frontmatter` |
| `catalog.rs` | Prepared skill snapshot and bounded directory, file-content and source checks for reuse. |
| `spec.rs` | Name, description, compatibility, descriptive-metadata and line limits |
| `document.rs` | Origin, trust and the recall `Document` for a skill |
| `discovery.rs` | Pull of index-listed remote skills into the cache directory |
| `builtin.rs` | Embeds `bundled/*/SKILL.md`; fills the `report` runtime snapshot |
| `bundled/<id>/SKILL.md` | `ycoding`, `chatgpt-connectors`, `browser-use`, `computer-use`, `report` |
| `instructions.rs` | The `core/skill-guidance` block and its removal notice |

## Rules

- Source order is a contract: bundled skills, `~/.claude` and ancestor `.claude/skills`, `~/.agents` and ancestor `.agents/skills`, global and `.ycoding` skill directories, configured `skills` entries, then the per-repository directory. A later source replaces an earlier skill with the same ID ([repository resources § Sources](../../../../../docs/repository-resources.md#sources)). Do not add a source without placing it in that order.
- A skill is a directory with `SKILL.md`; discovery stops at the first one per directory. An invalid skill is skipped with an `invalid-frontmatter` diagnostic, never loaded partially.
- Name and size limits live only in `spec.rs`. Unknown activation metadata never broadens activation; `manual` excludes implicit activation.
- Bundled skills are product text. Edit `bundled/<id>/SKILL.md` directly, keep them valid under `spec.rs`, and keep `builtin.rs` `DOCUMENTS` in step when adding or removing one. Disabling the `ycoding.skill` plugin removes them.
- Listing a skill reads metadata only. Skill bodies and supporting files are read when the skill is loaded, after the `skill` permission allows it. Never read bodies while listing or connecting.
- Pulled catalogs write only under the cache directory the `Service` was given; never write into a repository or the global config.
- Changing a skill's description or activation metadata changes its recall `Document` hash and re-indexes it; `document.rs` must stay deterministic.
- Dependencies: `../discovery`, `../config`, `../recall::document`, `crate::event_feed`, `crate::extension::plugin` (plugin disablement). No import of `crate::session` runner code except the `crate::session::skill` types already used here.

## Changing it

1. Write the failing test first in `apps/core/tests/`: format rules in `skill_spec.rs`, `skill_document.rs` and `skill_metadata.rs`; discovery and scope in `skill_scope.rs`, `discovery_repository.rs` and `discovery_files.rs`; pulls in `skill_pull.rs`; activation in `skill_activation.rs`; the tool in `tool_skill.rs`; parity in `skill_parity.rs`; Session status in `session_skill_status.rs`.
2. Update [`docs/repository-resources.md`](../../../../../docs/repository-resources.md#skills) (sources, format, loading) and, for activation semantics, [`docs/cue-retrieval.md`](../../../../../docs/cue-retrieval.md) and `specs/cue-recall-engine.md`.
3. A bundled-skill text change that describes behavior must match the owning docs; the `ycoding` skill points readers at them.

## Checks

- `cargo test --locked -p ycoding-core --test skill_spec --test skill_document --test skill_metadata --test skill_scope --test skill_pull --test skill_activation --test skill_parity --test tool_skill --test session_skill_status`
- `cargo test --locked -p ycoding-core --test builtin_plugins` for bundled-skill registration.
- `cargo fmt --all -- --check` and `cargo clippy --locked -p ycoding-core --all-targets -- -D warnings`.
