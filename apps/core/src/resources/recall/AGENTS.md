# Recall engine guide

The retrieval engine behind Cue & Recall: Markdown chunking, a Tantivy BM25 index, exact matching, local BGE-small embeddings and reciprocal rank fusion. It must never decide authority, read a Session, or write knowledge; it ranks documents it is handed and returns scored candidates.

## Owns

- Turning a `Document` (concept, skill or experience) into indexed fields and chunks.
- The persisted lexical index, the vector cache and the pinned embedding model.
- Calibration defaults, relevance gates, fusion and the `Retrieval` result with per-method scores and reasons.

Not here: eligibility, permissions, budgets, injection and receipts (`apps/core/src/session/recall.rs`, `apps/core/src/session/activation.rs`), the memory store that supplies concepts (`../memory/`), and skill catalogs (`../skill/`).

## Layout

| Path | Responsibility |
| --- | --- |
| `document.rs` | `Document`, `Kind`, `Scope`, `Fields`, `Lifecycle` (the engine's only input type) |
| `candidate.rs` | `Query`, `Candidate`, `Method`, `Reason`, `Retrieval`, `Signals`, `Budget` |
| `event.rs` | Tool events, the one error normalizer, lesson matching and the `Lessons` interface that Harness² implements |
| `analysis.rs` | The `cue` analyzer, its `REVISION`, the stop-word list |
| `markdown.rs` | Heading-aware chunking and chunk hashes |
| `index.rs` | Tantivy schema, field boosts, `sync`, exact-match tiers, corruption handling |
| `semantic.rs`, `vectors.rs` | Embedding queue and model load; the `CUEVEC01` vector cache |
| `provision.rs` | The model pin, SHA-256 verification, the explicit download |
| `hybrid.rs` | `Retriever`, `Calibration`, gates, `rrf_score` |
| `event.rs` | Tool events, error normalization and the Harness² `Lessons` contract |
| `evidence.rs` | The strong-evidence rule, short-prompt names and long-prompt pieces |
| `error.rs` | Engine errors |

## Rules

- The engine is a pure ranker. It takes no permission, Session or configuration input beyond a `Query`; filters (kinds, scopes, tags, types, `now`) are applied before the limit.
- The index is derived and disposable. It is keyed by scope, source, content hash and `analysis::REVISION`. Changing tokenization, a field boost or the stored schema means bumping `REVISION` (or the key built in `index.rs`) so old generations are not reused. Corrupt files are left in place and results come from a volatile in-memory index; never delete user bytes to repair.
- Calibration defaults are tuned against the labelled fixtures. Changing a constant in `Calibration`, the chunk sizes in `markdown.rs` or the query instruction in `semantic.rs` requires rerunning the quality tests and, for a claim in the docs, the benchmark ([Cue & Recall § Benchmark](../../../../../docs/cue-retrieval.md#benchmark)).
- The model is `BAAI/bge-small-en-v1.5` at the revision pinned in `provision.rs`, 384 dimensions, loaded offline. Only the explicit install path downloads it, and every file is checked against its pinned size and SHA-256 before the `.verified` marker is written. Never add a code path that fetches a model during recall.
- Missing or unloaded embeddings degrade to lexical results and report `Semantic::Unavailable`; they are never an error for the caller.
- Results are deterministic: ties break by canonical ID, and an inactive document ranks after active ones.
- Dependencies: `tantivy`, `fastembed`, `icu_*`, `ring`, `cyper` (provisioning only). No import of `crate::session`, `crate::tools` or `ycoding-store`.
- On macOS, `apps/core/build.rs` links `clang_rt.osx` so the ONNX runtime links; do not remove it ([Cue & Recall § Build requirement](../../../../../docs/cue-retrieval.md#build-requirement-on-macos)).

## Changing it

1. Write the failing test first. Engine behavior goes in `apps/core/tests/cue_recall_retrieval.rs` (exact tiers, lexical order, filters, rebuild, corruption, busy writer); held-out quality in `cue_recall_fixture_quality.rs`; Markdown chunking in `precision_markdown_retrieval.rs`. Unit tests for the pin, vectors and fusion sit in the `#[cfg(test)]` modules of `provision.rs`, `vectors.rs`, `semantic.rs`, `hybrid.rs` and `index.rs`.
2. A caller-visible type change also updates `../memory/retrieval.rs` and `apps/core/src/session/skill.rs` (`ranked_implicit`), which build documents.
3. Update [`docs/cue-retrieval.md`](../../../../../docs/cue-retrieval.md) and, when the contract changes, `specs/cue-recall-engine.md`.

## Checks

- `cargo test --locked -p ycoding-core --test cue_recall_retrieval --test cue_recall_fixture_quality --test precision_markdown_retrieval --test okf_conformance`
- `cargo test --locked -p ycoding-core --lib resources::recall::`
- Benchmarks are manual: `cargo bench -p ycoding-core --bench cue_recall -- --variant <bm25|bge|hybrid|precision|scale|prefix> --scratch <dir> [--models <dir>]`. The test target `cue_recall_bench` compiles the same benchmark module.
- `cargo fmt --all -- --check` and `cargo clippy --locked -p ycoding-core --all-targets -- -D warnings`.
