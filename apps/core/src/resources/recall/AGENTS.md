# Recall engine guide

Cue & Recall ranks the documents its callers supply. It does not grant authority, read Sessions, write knowledge or decide which references reach a model.

## Owns

- Derive searchable fields and heading-aware passages from concepts, skills and experiences.
- Maintain the lexical index, scoped vector journals, local embedding worker and verified model recipes.
- Return deterministic candidates with evidence for each contribution, the requested route and the semantic work actually performed.

The memory service owns collection eligibility and reconciliation (`../memory/`), and the skill resolver owns its catalog (`../skill/`). Session code owns assembly, token budgets, receipts and replay. The decision service owns ranking policy. Profile administration goes through `apps/core/src/tools/builtin/memory/profiles.rs` and the authenticated local runtime handler.

## Layout

| Path | Responsibility |
| --- | --- |
| `document.rs`, `candidate.rs` | Source identity and lifecycle; queries, filters, budgets, method ranks, decisions and signals |
| `event.rs` | Tool events, error normalization and the Harness² `Lessons` contract |
| `analysis.rs`, `markdown.rs` | Versioned Unicode and Thai analysis, fields, chunk hashes and original section spans |
| `index.rs` | Tantivy schema, postings, boosts, eligibility, writer fences and live metadata repair |
| `evidence.rs`, `router.rs` | Strong evidence, long-prompt pieces, intent routes and bounded local ordering |
| `hybrid.rs` | Owner publication, calibration, best-passage scoring, fusion and abstention |
| `semantic.rs`, `semantic/{worker,schedule,query}.rs` | Profile identity, scope and owner generations, offline ONNX, bounded queues, retries, query coalescing and health |
| `semantic/search.rs`, `semantic/search/hnsw.rs` | Packed exact scoring, HNSW and quantized shortlists with full-precision rescoring |
| `vectors.rs`, `vectors/journal.rs` | Byte-accounted snapshots, eviction, checksummed `CUEVEC02` deltas, checkpoints and recovery |
| `provision.rs`, `semantic/{readiness,staging}.rs` | Pinned downloads, verified local bytes, hybrid evidence binding and staged vector generations |
| `error.rs` | Engine errors |

## Rules

- Apply scope, kind, raw tag, type, visibility, lifecycle and seen-content constraints before filling a limited pool. Preserve strict identifiers, exact tiers, deterministic ID ties and separate source ranks. Only a contributing BM25 rank **and** a contributing semantic rank earn RRF. A missing cosine is not zero or a semantic vote.
- Keep derived data outside Markdown. Invalidate stamps and incompatible schemas when analysis, boosts or fields change. Preserve unverified or busy indexes. Repair only a proven live, in-place metadata interruption under both locks, preserving the original bytes. Never sweep a directory to recover it.
- Bind cache entries to the full recipe, artifacts, analyzer, chunk revision, generation and authorized scope. Use the actual passage keys. Reject late jobs outside live membership. Reconcile transient backlog on producer wake; never poll a collection or infer completion from an empty queue.
- Only explicit, authorized installation downloads files. Keep `BAAI/bge-small-en-v1.5` as the default and `intfloat/multilingual-e5-small` separate. Validate pins, sizes and digests on load; a marker is not inference. Keep lexical fallback and the previous selection recoverable. Do not promote a model, route or accelerator from a fixture or an isolated score.
- Run scans, Tantivy, ONNX, file operations and blocking waits off Compio cores. Keep publication locks short. Record fixed-category diagnostics at the caller, not raw queries, IDs or vectors in the ranker.
- Dependencies: `tantivy`, `fastembed`, `icu_*`, `ring`, `cyper` (provisioning only). No import of `crate::session`, `crate::tools` or `ycoding-store`.
- On macOS, `apps/core/build.rs` links `clang_rt.osx` so the ONNX runtime links; do not remove it ([Cue & Recall § Build requirement](../../../../../docs/cue-retrieval.md#build-requirement-on-macos)).

## Changing it

1. Prove the failing boundary first. Use `cue_recall_retrieval` for ranking, filters and contention, `precision_markdown_retrieval` for chunks, `memory_main_parity` for recovery and `recall_reconciliation` for source changes and revocation. Check assembly and replay with `session_recall_boundary` and `prompt_prefix_stability`.
2. Trace caller changes through `../memory/{retrieval,search,recall}.rs`, `apps/core/src/session/{skill,activation,recall}.rs` and their consumers. Match public changes to Schema, Protocol, generated bindings and client receipt views. Update [Cue & Recall](../../../../../docs/cue-retrieval.md) and its [contract](../../../../../specs/cue-recall-engine.md).
3. For changes to pins, chunking, gates or ordering, run the affected quality controls. Only on request, follow the [real benchmark procedure](../../../../../docs/cue-retrieval.md#benchmark) with verified local assets and independent observations. `cue_recall_bench` compiles the same module; a passing test is not a performance or relevance comparison.

## Checks

- `cargo test --locked -p ycoding-core --lib resources::recall::`
- `cargo test --locked -p ycoding-core --test cue_recall_retrieval --test cue_recall_fixture_quality --test precision_markdown_retrieval --test cue_recall_bench --test okf_conformance`
- `cargo test --locked -p ycoding-core --test recall_reconciliation --test recall_event --test memory_main_parity --test session_recall_boundary --test prompt_prefix_stability --test tool_memory`
- For native profile actions, run `cargo test --locked -p ycoding-runtime --test session_local_operations cue_profile::` and `cargo test --locked -p ycoding-tui --test terminal_workbench cue_profile::`.
- `cargo fmt --all -- --check` and `cargo clippy --locked -p ycoding-core --all-targets -- -D warnings`.
