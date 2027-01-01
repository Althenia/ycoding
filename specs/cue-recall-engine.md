# Cue and Recall

Design contract. The engine selects knowledge and procedures for the next model request. It does not author knowledge, run procedures, or grant access. The [tool contract](#tool-contract) defines the observable behavior of retrieval and repair.

## Sources and ownership

Use one Rust reader and retrieval pipeline for automatic recall, skill selection and tool consumers. An OKF 0.3 bundle contains the authoritative memory. A standard skill directory contains its `SKILL.md` and optional supporting files. A served skill must supply the same document; an advertisement alone is not a procedure. Keep verified MCP resource identity, manifest digest, scope and resource access checks. Build shipped procedures from standard skill files. Do not treat a transcript, search index or filesystem watcher as an alternative source of truth for memory.

The memory store, parser and generation cache live in `apps/core/src/resources/memory`. `apps/core/src/resources/recall` owns lexical and semantic retrieval. `apps/core/src/tools/builtin/memory.rs` checks authority. Reuse a coherent projection for unchanged prompts, continuations and tool batches. Recheck source digests, collection identity, access and lifecycle at consumption. The projection cannot publish knowledge or confer trust.

The native skill resolver constructs an eligible catalog from configured, embedded, pulled and MCP sources. Rank the permitted metadata, not private skill bodies or supporting files. Discovery and explicit load remain separate. See [repository resources](../docs/repository-resources.md) and the [registration boundary](#plugin-registration-boundary).

The runner owns eligibility, token accounting, request assembly and replay. The [receipt schema](../apps/schema/src/recall.rs) and [event definitions](../apps/schema/src/session_event.rs) own the durable shape. TUI, Desktop and Web project the same decisions from the log and live feed; they do not rank, reauthorize or fetch bodies to reconstruct scores.

## Cues and activation grammar

Consume `session.input.promoted` before encoding the admitted request, `session.compacted` after successful compaction, and `skill.updated` to invalidate discovery. Use internal identifiers `command.invoked` for an admitted command and argv, `path.selected` for a resolved workspace path, `session.recovered` for the reconstructed Session, and `memory.changed` after committed content changes. Internal identifiers do not create public events. Only a trusted runtime transition emits a cue. Text that spells an event or resembles a shell command is ordinary query text. Replay the same Session event identity at most once per source revision and prompt assembly; do not replay tool actions.

```yaml
---
name: rust-build
description: Diagnose Cargo build failures.
metadata:
  version: "1"
  activation: auto
  keywords: "cargo build, linker"
  events: "command.invoked"
  commands: "cargo build, cargo check"
  paths: "rust/**/Cargo.toml, rust/**/*.rs"
---
```

`metadata` is the Agent Skills extension point: both keys and values are strings. These six keys define this activation vocabulary; the upstream specification does not prescribe their meanings. `version` is an opaque nonempty skill version, not a permission or ranking weight. Match `activation` case-sensitively. Omitted activation leaves ordinary discovery and explicit loading available. `manual` excludes all implicit activation. For `auto`, split list values on literal commas, trim surrounding whitespace, deduplicate, and reject empty terms or malformed values for automatic selection. Unknown metadata stays untouched. Invalid activation metadata never broadens activation. Do not interpret a top-level or prefixed spelling as a trigger.

Events match whole identifiers. Command patterns match literal argv prefixes on token boundaries, with no shell evaluation, substring match, expansion or regex. Paths use `/`-separated workspace-relative globs (`*` within one segment, `**` across segments, `?` for one nonseparator); reject absolute paths, `..` and escapes including symlinks. Keywords feed lexical retrieval. Event, command and path matches are alternatives. Filter by visibility, scope, permission and conflict policy before using any result. An explicit ID takes precedence; if denied or missing, do not replace it with a near match. Deterministic cues precede implicit relevance. Repeated cues for one document produce one activation.

## Retrieval and context

Keep query expansion local to the current Session. A precise new task overrides earlier signals. Abstain on unresolved continuations. A prompt mentioning a path is not proof of access to it. Automatic memory requires the repository collection, an available memory tool and effective allow for both memory and memory reads. Shared knowledge requires explicit scope. Delegation may restore authorized references from a direct parent's receipts, not its conversation.

### Evidence and ordering

Apply the caller's scope, kind, raw tag, type, activation, lifecycle and seen-content filters before the final limit. Excluded hits can explain a rejection but cannot occupy a scoring slot, trigger exact sufficiency or supply graph context. Use the [calibrated lexical pass](../docs/cue-retrieval.md#calibration) first. The intent router may avoid a query embedding; it cannot relax a threshold, authorize a source or turn a path into a fuzzy lookup.

Keep exact matches ahead of other results within the same lifecycle tier. A measured cosine below the confirmation floor can disqualify a gated non-exact lexical hit. An absent cosine is not a measured failure: a qualifying lexical hit can remain lexical. A semantic-only match must clear its own floor. Fuse only two actual contributions, using their one-based source ranks. In a mixed list a single contribution orders by its reciprocal rank without acquiring a fused method or score. Break ties by canonical ID and then scoped key. A route, a loaded model and a scored passage are three different facts.

Local ordering may permute only the competing, eligible shortlist. Preserve explicit, cue and exact positions. Do not traverse a repository graph to add candidates. The decision service compares two orders under the same budget; control, shadow, cancellation, invalid evidence and timeout retain the original order. A later read of an omitted revision is distinct from a mention, delivery, correction or completed task. None alone proves a causal benefit.

### Delivery and replay

Append untrusted references after the eligible prefix, preserving system instructions, tool definitions, mandatory messages, call/result pairs and provider affinity. Fit whole references including provenance, skipping an oversized item rather than truncating it or compacting to make space. Enforce the [automatic context limits](../docs/cue-retrieval.md#flow) across skills, replay, delegation and fresh memory: automatic skills cap at 2,048 estimated tokens (`AUTOMATIC_TOKEN_LIMIT`), ordinary fresh memory and event blocks cap at 768 (`MEMORY_TOKEN_LIMIT`), eligible prompt memory may borrow unused room up to 1,536 (`2 * MEMORY_TOKEN_LIMIT`) only when the input ceiling is known and at least two distinct eligible groups have exact or qualifying BM25 evidence, and delegation, replay, skills and fresh references share a combined cap of 2,816 (`AUTOMATIC_TOKEN_LIMIT + MEMORY_TOKEN_LIMIT`) bounded by provider headroom. Group identical authorized content with its matching IDs. Do not inject an already restored revision again.

A selected section is a nonempty half-open UTF-8 byte range in the original source, not the normalized embedding text. Preserve the parent revision separately from the section digest, heading path and chunk identity. Never substitute a different section on replay. Check current scope, permissions, lifecycle, parent bytes and section identity again; remove invalid references and allow fresh selection where applicable.

Record selection identity, position and source revisions, not memory bodies. The writer emits `session.recall.recorded.2`; retain readable historical receipts without fabricating absent evidence. A fused decision requires both ranks and a fusion score. A byte range requires both endpoints, the section digest and a chunk digest. Preserve a measured score without a rank as a measurement, not a vote. Selection and activation ranks are distinct from the source ranks. An injected item in a receipt describes assembly, not a provider acknowledgement. See [receipts and restore](../docs/cue-retrieval.md#receipts-and-restore).

## Persistence and recovery

Read OKF 0.3 as UTF-8 Markdown with YAML 1.2 core mappings. A concept needs a nonempty type. Preserve unknown keys, raw content and bundle-relative IDs. Exclude reserved index and log files, dot directories, and nonconcept assets from retrieval. Respect bundle-root and file-relative references without escaping containment. Do not promote malformed freshness, unknown lifecycle states or stale verification into trusted facts. Do not execute embedded computations or fetch sources. Keep recoverable trash outside the visible bundle tree.

On first use by a new build, acquire the exclusive migration fence over all affected roots. Refuse concurrent unfenced writers; an open older writer is not a verified snapshot. Inventory active and archived documents, receipts, unknown files, links, IDs, permissions, content digests, scope boundaries and repository identity. Create a private read-only rollback copy, re-read it, and compare against the locked source before staging. A count alone cannot verify backup. Compare restored tool-visible content, digests, receipt identities and graph targets. Validate conforming entries independently and verify that each recorded preservation exception keeps its original name, bytes and digest. If either comparison fails, leave the source authoritative and report the affected identity and reason, without its content.

Flush staged files and directories, then atomically publish one generation pointer on the same filesystem and sync its parent. The pointer selects the complete old or complete new collection set. Leave the backup outside the active store. Restart before publication discards or verifies owned staging; restart afterwards verifies the committed generation without importing again. No automatic purge, lossy normalization, duplicate write or empty-store substitution. For ordinary mutations, compare the expected digest under the writer fence; refresh derived indexes after the authoritative commit. Report committed mutations accurately on index failure. Reconstruct selection after compaction or recovery against current source revisions and permissions, not solely from old message bodies.

The legacy writers do not share a fence. Native memory locks `.locks/collection.lock`; Bun memory uses a reclaimable heartbeat directory; Meeting's proposal writer locks `.locks/meeting-write.lock`. Bun checks its owner token when releasing the lease, not immediately before replacing the file. A paused process can therefore outlive its lease. Neither an empty lock directory nor two matching inventories establish that an old writer cannot commit later. Require an exclusive cutover that drains these writers and prevents them from reopening the roots. Without that guarantee, leave the old roots authoritative and do not publish the generation. While a cutover is refused, reads keep serving the authoritative old roots, mutations fail with an error that names the affected root and the reason, and the decision holds until the store is opened again.

### Derived generations

One collection and model binding shares a projection across worktrees. Publish one coherent generation of stamps, lexical membership, links and event lookups. Watch notifications are hints. A reader checks the current binding, revision, lifecycle and source before consuming a result. An unchanged warm lookup must not enumerate, reparse or synchronize the collection. Keep governor admission outside the collection writer fence and ranking, blocking I/O and waits outside the generation mutex. Cancel stale work rather than publishing it for a replacement owner.

Default collection limits are 1,000 concepts, 8 MiB total and 64 KiB per concept. The projection lane coalesces work with a 60-second deadline. Lexical disk admission accounts for both index versions and staging against 512 MiB. This is not a measured peak for storage or memory. A busy, untrusted or expired persistent write can use current in-memory results. Never clear a directory to repair an index. Only proven in-place interruption of the open manifest permits [guarded replacement](../docs/cue-retrieval.md#index-storage-and-lifecycle); preserve the original and unrelated files.

The vector space binds every model input including the pin, preprocessing, pooling, normalization, dimensions, truncation, analyzer and chunk revision. Separate generations, collection roots and skill namespaces. A vector belongs only to live passage membership. A deleted source cannot return through a late job or journal replay. Scoring considers available passages, reports incomplete coverage and preserves lexical retrieval. Neither a marker nor zero queued jobs establishes readiness.

## Boundary acceptance

| ID | Starting state and action | Required observation |
| --- | --- | --- |
| AC-01 | Load a conformant bundle with an unknown type, extension object, scalar tag, reserved files, relative links and a symlink outside its root; discover a standard skill without activation keys. | Preserve the concept and extension; treat the scalar as one tag. Neither reserved files nor external targets become concepts. The skill remains explicitly loadable. |
| AC-02 | Promote an explicit request for `rust-build` beside a stronger keyword candidate. Repeat with permission denied, then with a manual-only skill and an implicit query. | Only the requested skill activates on success, nothing substitutes on denial, and the manual skill never activates implicitly. No permission or tool invocation follows from activation. |
| AC-03 | Register separate auto skills for `command.invoked`, `cargo check`, and `rust/**/*.rs`. Submit each cue in isolation, then submit argv `cargo checker`, a path in another repository, a quoted event name and invalid array metadata. | The first three match their eligible rules; the counterexamples do not trigger a deterministic activation. Unknown and unconfigured skills remain discoverable. |
| AC-04 | Search a permitted collection for matching terms and an unrelated query. | Matching entries have positive BM25 scores and deterministic order; the unrelated query injects nothing. |
| AC-05 | Query a permitted repository twice, modify one concept, delete another, open an unrelated repository, then remove the derived index. | Stale and foreign content never appears. Rebuild yields the same eligible results. No authoritative file changes during lookup. |
| AC-06 | Interrupt a rebuild or exceed a rebuild resource limit. | An unpublished in-memory index can return current matches. An incomplete build never replaces a committed snapshot. |
| AC-07 | Select the same content by two routes; assemble requests at the token boundary and one token below it. Change only the query, then recover and compact the Session. | Content and provenance fit the budget; stable prefix bytes do not change. The first subsequent request restores eligible active skills and relevant memories once. A deleted or newly denied item stays absent. |
| AC-08 | Race two Sessions with different replacements for one digest. Interrupt a synthetic migration during backup, staging, before pointer publication and immediately after it. Repeat from a read-only copy. | Exactly one replacement wins. Every restart exposes one complete generation; rerun preserves bytes, digest fences, graph targets, archived entries and receipts. A failed backup comparison leaves the old store untouched. |
| AC-09 | Invoke all 16 [memory tool actions](../apps/core/src/tools/builtin/memory.input-schema.json) and skill load, repeat load and resource read via the registered tools. Exercise explicit Session activation via native dispatch and client controls. | Preserve schemas, limits, authority, exact content and recovery operations. All surfaces project the same selected IDs. Native profile controls do not extend tool authority. |
| AC-10 | Search the frozen synthetic holdout with the native BM25 implementation. | Resolve at least 8 of 10 diagnostic answers, retrieve at least 6 of 8 relevant IDs in the first five hits, and abstain on both negative queries. |
| AC-11 | Write one conforming concept and place an existing `---\ntype: Decision\nnote: cobalt\n` entry next to it. Migrate, interrupt before and after publication, and rerun. Read, list and search for `cobalt`, then repair with the original digest. | Both IDs survive. Before repair the raw entry keeps its exact bytes and SHA-256; search finds it and diagnostics identify how to repair it. A stale repair changes nothing. A valid repair clears the diagnostic. A new unterminated write fails with the fix and creates no entry. |
| AC-12 | Query a corpus with ID, title, tag and phrase matches, a weak lexical match and an unrelated query. Repeat with an unchanged index and a fresh in-memory index. | Matching and filtering precede the limit. Identical lexical inputs give the same scores and order. Without a model, a query with neither exact nor lexical evidence returns nothing. |
| AC-13 | Rank permitted hits with and without a winning passage, then restore a selected section after an intervening edit or denial. | Missing semantic evidence cannot produce RRF. A surviving section matches the original byte range and both digests. Changed or denied material stays absent. |
| AC-14 | Damage an open manifest in place while deleting a source. Repeat with a replacement manifest, an occupied backup name, or an invalid first open. | A verified repair reopens with current membership and preserves the damaged bytes. Unverified files and existing backups remain untouched. |
| AC-15 | Read local profile status, pause, reuse the old digest, then reopen. Attempt the operation from a child or remote peer. | A permitted pause survives restart. Stale or unauthorized calls cannot change it. A marker cannot satisfy inference or promotion checks. |
| AC-16 | Supply a real corpus with a fixture-only flag, a reused measurement root, missing observations or mismatched paired reports. | Reject the invalid measurement rather than falling back to synthetic data, inventing evidence or changing defaults. |

## Plugin registration boundary

Native embedded skill records and directory sources enter the same catalog. The catalog's ability to accept an embedded record is not an external plugin grant. A served skill must still pass the applicable resource and scope checks; an advertisement is not a loaded body. See [catalog construction](../apps/core/src/resources/skill/catalog.rs) and [MCP skills](../apps/core/src/resources/mcp/skills.rs).

## Measurement and dependency gates

The [benchmark](../docs/cue-retrieval.md#benchmark) distinguishes regression fixtures, source inventory, ranking, isolated repository candidate selection and observed offline wire validation. Never combine them into a single success rate. Bind paired results to the same source and eligibility digests, observation bytes, cutoff, analyzer, chunk version and measurement level. Keep families in one split and preserve independent negative labels. A comparison is not a switch request. A result without a real query call cannot demonstrate semantic inference; an all-fallback accelerator run cannot establish a crossover.

For a profile switch, require two original real hybrid reports for the active and candidate pins. Verify the current snapshot, membership, profile-specific readiness, persisted and reopened coverage and exact held-out denominators. Each of the five language groups must have both positive and negative evidence, with no regression on any gated metric and at least one gain overall. A receipt binds inputs but is not a signature. The trusted local operator selects the exact report digests. See [profile evidence and activation](../docs/cue-retrieval.md#profile-evidence-and-activation).

| Upstream revision | Inspected surface | License and distribution rule |
| --- | --- | --- |
| [Open Knowledge Format `527e81a`](https://github.com/open-knowledge-format/open-knowledge-format/tree/527e81aff55992be21507e97004286789126f88c) | `SPEC.md` v0.3 and `skills/okf-generate/scripts/validate.py` | Apache-2.0; implement the format, retain license and applicable notices for copied material. |
| [Agent Skills `83021e2`](https://github.com/agentskills/agentskills/tree/83021e2be457a9b6679148719c1f6074f0ad975e) | [published specification](https://agentskills.io/specification), `skills-ref/src/skills_ref/validator.py` | Root and reference code Apache-2.0; documentation CC-BY-4.0. Describe interoperability independently; attribution applies to reproduced or adapted documentation. |
| [Tantivy `605f7e9`](https://github.com/quickwit-oss/tantivy/tree/605f7e989072cea5d76fc658c256e62deb9f68c9) | `src/query/bm25.rs`, collection statistics provider | MIT; include copyright and permission notice for the shipped crate. |

The repository distributes its code as AGPL-3.0-only. MIT and Apache-2.0 code can be included with their respective terms and notices preserved. Keep the existing upstream MIT notice. Inspect transitive dependencies, target availability and applicable attributions; update `NOTICE` for material actually included. Study of an algorithm is not incorporation of the upstream implementation.

## Tool contract

1. The `memory` tool's `search` action is a broad lookup. The zero BM25 floor does not turn a missing term into a match, and typed filters still apply. Exact priority and semantic contributions can change the order. The displayed score is not a cross-query confidence or a substitute for method ranks. Automatic delivery has stricter gates.
2. New writes require OKF 0.3 §4 frontmatter. An existing entry missing its closing delimiter is a preservation exception, not a reason to refuse migration or rewrite data. Leave its original ID, path and bytes in place. Index its raw text, use its exact-byte digest, and expose repair guidance in the existing warnings array. Do not create a shadow copy for serving reads. An explicit, digest-checked conforming replacement is the repair. The mixed collection switches atomically with a verified backup, and rerunning never modifies unrepaired entries.
3. Tool `model-install` requires explicit authorization and installs the active pin only. `status` does not install or switch. Shared profile changes require the private, Session-scoped [`cue.profile` operation](../protocol/ycoding/v5/session.proto), a matching authenticated local client, a current bound root, independent permissions and guardrails over actual resources. A request flag alone confers no authority.
4. Compare the expected profile digest at mutation, except for installation. Persist pause, retry and staging state separately from OKF. Reindex and switch prepare an isolated generation; a successful stage does not change the serving model. Authorize both the serving journal and its separate checkpoint, including their locks, before staging. On restart validate both copies for a new generation and load the pin offline before activation. A rollback to a retained generation verifies its immutable checkpoint, not its mutable journal, and never overwrites live membership. A failed activation keeps the prior selection. Rollback cancels a pending stage or stages the previous selection; it never restores old Markdown or relaxes access checks.

## Tests

The [engine checks](../apps/core/src/resources/recall/AGENTS.md#checks) cover ranking, recovery and the profile boundary. Exercise `memory_cutover`, `memory_okf_write`, `skill_activation`, `decision_feedback` and `prompt_prefix_stability` for the associated cross-module invariants. The synthetic threshold in AC-10 is a regression control, not multilingual, provider or task-outcome evidence.
