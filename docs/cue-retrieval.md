# Cue retrieval

Cue retrieval ranks recall documents (memory concepts, skills, and experiences) for a query. It lives in `apps/core/src/resources/recall` and serves memory search, repository recall, and skill selection. The contract types (`document`, `candidate`) are shared by every producer and consumer of recall.

## Pipeline

1. **Markdown-aware indexing and chunking.** `apps/core/src/resources/recall/markdown.rs` parses Markdown documents by ATX heading hierarchy (`#`–`######`) while keeping fenced code blocks (` ``` ` / `~~~`) intact and never treating comments inside code fences as headings. Each chunk carries its document title, path context, and heading breadcrumb (`Title > Section > Subsection`) within a 128–256 estimated-token target (hard cap 380 tokens, safely below `bge-small-en-v1.5`'s 512-token input limit so long documents are never silently truncated). Identical and near-duplicate chunks (`Jaccard >= 0.90`) are deduplicated before embedding. Trailing negative-routing clauses (`Not for ...`, `Do not use for ...`) are stripped from skill descriptions before lexical indexing and embedding.
2. **Lexical search.** Tantivy indexes each document into weighted text fields (`title` 3.0, `headings` 2.5, `identifiers` 3.0, `tags` 2.0, `keywords` 2.0, `description` 2.0, `doc_type` 2.0, `body` 1.0, `relationships` 0.5). Single-token keywords index as unigrams; multi-word keywords (such as `spring boot` or `junit 5`) match only as contiguous phrases via `keyword_phrases`, preventing stray unigrams from triggering unrelated skills. Queries run through the `cue` analyzer (`a4`): Unicode NFC normalization, lowercase underscore-preserving word tokens, English function-word and generic-verb (`use`/`used`/`using`) stopword removal, and filtering of bare 1–2 digit purely numeric tokens (preserving 3+ digit codes such as `404`/`500`/`137` and alphanumeric identifiers such as `v2`/`sha256`). Exact id, title, tag, identifier, and body-phrase matches rank above BM25 hits.
3. **Semantic search.** `BAAI/bge-small-en-v1.5` (384 dimensions, ONNX via FastEmbed, `Pooling::Cls`, L2-normalized vectors) embeds every Markdown chunk without any query instruction and caches chunk vectors by content hash in `<data>/recall/vectors.bin`. Queries prepend the BGE retrieval instruction (`Represent this sentence for searching relevant passages: `) exactly once. Per-document semantic score is the maximum cosine similarity across the document's chunks. Stale chunk vectors are evicted when documents are modified, renamed, or deleted while keeping vectors owned by other retrievers sharing the process-wide `Semantic` instance.
4. **Precision-first gating and fusion.** Rank fusion (RRF, `k = 60`) never acts as proof of relevance; candidates must independently clear relevance gates before entering fusion:
   - Multi-term implicit lexical queries require at least two matched query terms (or a full multi-word keyword phrase / exact match).
   - When the semantic model is ready on implicit gated queries, non-exact BM25 candidates are independently verified against semantic cosine similarity and vetoed if below `semantic_confirm_floor` (`0.62`).
   - Standalone semantic candidates must clear `cosine_floor` (`0.72`).
   - Active authoritative documents always outrank deprecated or superseded documents even on explicit searches without a `now` timestamp.
   - When no candidate satisfies its gate, retrieval returns an empty list rather than forcing top-K results.

Explicit non-implicit queries skip semantic inference when an exact match exists or the top BM25 score reaches `lexical_sufficient`. Each result carries its signals (query terms, matched terms, top and second BM25 score, top cosine, whether semantic search ran).

## Calibration

`Calibration` holds the thresholds. Defaults:

| Field                    | Default | Meaning                                                                   |
| ------------------------ | ------- | ------------------------------------------------------------------------- |
| `bm25_floor`             | 3.1     | Minimum BM25 score, in IDF units, for a lexical candidate.                |
| `cosine_floor`           | 0.72    | Minimum cosine similarity for a standalone semantic candidate.            |
| `semantic_confirm_floor` | 0.62    | Minimum cosine similarity required to confirm a non-exact BM25 candidate. |
| `lexical_sufficient`     | 3.7     | Explicit-search BM25 score above which semantic search is skipped.        |
| `rrf_k`                  | 60      | Reciprocal rank fusion constant.                                          |
| `pool`                   | 50      | Candidates taken from each method before fusion.                          |

BM25 floors are multiplied by `ln(1 + (N - 0.5) / 1.5)` for an index of `N` documents, so one setting holds across corpus sizes. A calibration with `bm25_floor: 0`, `cosine_floor: -1`, and a very large `lexical_sufficient` yields a ranked list without abstention; the benchmark uses it for the `ranked` rows.

## Query and selection

A `Query` carries the text, a `limit`, and optional filters: `kinds` (concept, skill, experience), `scopes`, `tags`, `types`, `implicit`, and `now`. Three fields bound what a caller injects:

- `seen` lists content hashes already delivered in earlier turns. Candidates with those hashes are dropped.
- `budget` caps selection with `total_bytes`, `per_kind_bytes`, and `per_kind_candidates`. A candidate that would exceed a cap is skipped and later, smaller candidates can still fit. Unset caps mean unlimited.
- `implicit` marks automatic recall. Implicit queries skip manual-activation documents and collapse documents with identical content hashes into the best-ranked one, which lists the rest in `aliases`. Explicit queries return every matching document.

Each `Candidate` reports `bytes`, the size of the document's title, description, and body, so a caller can account for its own usage. Filtering, deduplication, and budgets run after ranking and before `limit` is applied.

## Index storage and lifecycle

- The Tantivy index is a rebuildable cache under the owner's data directory. Every document has a key (`scope`, `kind`, `id`) and a content hash; `sync` upserts changed documents, deletes removed ones, and rebuilds when the analyzer revision changes. A reopen with unchanged content does no work.
- Automatic repository recall rejects stale, deprecated, and superseded concepts and records their lifecycle and freshness in recall telemetry.
- If the on-disk index cannot be opened or written, retrieval continues from an in-memory index. An index that cannot be opened is left untouched, together with any other files in its directory.
- Filters cover kind, scope, tag, document type, implicit-recall eligibility, and the evaluation time. A tag filter matches stored tags exactly, not keywords; exact tag queries normalize case and Unicode.

## Embedding model provisioning

`provision::provision` downloads the pinned `Xenova/bge-small-en-v1.5` revision (`model.onnx`, tokenizer, and config files, about 133 MB) from Hugging Face into the models directory, verifies each file's size and SHA-256, and writes a `.verified` marker. Downloads run only when a caller invokes provisioning. Until the model is provisioned and loaded, `Semantic::status()` is not `Ready` and retrieval returns lexical results with `semantic: Unavailable` in its signals.

Production memory search, harness experience recall, and skill selection share one process-wide `Semantic` model initialized in runtime `Globals`, backed by `<data>/models` and a persistent `<data>/recall/vectors.bin` cache. Loading is offline-only and warms automatically at startup when the pinned model is already provisioned; an unprovisioned model falls back cleanly to lexical retrieval.

Delegated sessions can restore references selected by their parent. Restoration checks the current source revision, lifecycle, location scope, and the child's permissions before adding references to its prompt. References remain untrusted data and count against the automatic context budget.

## Build requirement on macOS

The prebuilt ONNX Runtime static library calls `__isPlatformVersionAtLeast`, which the Rust toolchain does not link by default. `apps/core/build.rs` links `clang_rt.osx` from the resource directory of the `cc` compiler (`cc --print-resource-dir`) so release and test binaries link.

## Benchmark

`cargo bench -p ycoding-core --bench cue_recall -- --variant <name> --scratch <dir> [--models <dir>]` runs one variant against `benches/cue-recall-labelled.json` (144 labelled queries across development and holdout splits) or the 10-category Markdown precision suite (`precision`). Variants: `bm25`, `bge`, `hybrid`, `precision`, `scale` (1000 documents), and `prefix` (prompt-prefix stability). `bge` and `hybrid` need `--models` pointing at a provisioned model directory.

Quality on the full query set (`auto` applies the default floors; `ranked` applies none):

| Variant                  | Mode   | Recall@5 | MRR  | nDCG@5 | Abstained negatives |
| ------------------------ | ------ | -------- | ---- | ------ | ------------------- |
| Previous custom BM25     | auto   | 0.75     | 0.72 | 0.72   | 4 of 20             |
| Tantivy BM25             | auto   | 0.74     | 0.74 | 0.74   | 19 of 20            |
| BGE only                 | auto   | 0.73     | 0.70 | 0.71   | 14 of 20            |
| BGE only                 | ranked | 0.90     | 0.84 | 0.85   | 0 of 20             |
| Hybrid (BM25 + BGE, RRF) | auto   | 0.82     | 0.81 | 0.81   | 14 of 20            |
| Hybrid (BM25 + BGE, RRF) | ranked | 0.94     | 0.89 | 0.90   | 0 of 20             |

Paraphrase queries with no lexical overlap are where the methods differ: BM25 recalls none of them, BGE alone and hybrid recall 0.75 in `ranked` mode, and the default cosine floor limits `auto` mode to 0.31 on that group because paraphrase cosines cluster between 0.5 and 0.6.

Cost on the same corpus (one process, Apple silicon, release profile; the previous BM25 row comes from a separate run on the original code):

| Variant        | Cold first pass | Warm p50 | Warm p95 | CPU     | Peak RSS | Index on disk | Notes                                                       |
| -------------- | --------------- | -------- | -------- | ------- | -------- | ------------- | ----------------------------------------------------------- |
| Previous BM25  | 130 ms          | 67.8 ms  | 444 ms   | 43.9 s  | 47 MB    | 46 KB         | Custom scorer; includes a 4.5 s setup.                      |
| Tantivy BM25   | 15 ms           | 0.09 ms  | 0.19 ms  | 0.17 s  | 28 MB    | 91 KB         | Reopen sync 32 µs.                                          |
| Hybrid         | 164–172 ms      | 0.14 ms  | 3.5–3.6 ms | 5.1 s | 427–429 MB | 88 KB       | 96 of 144 queries skip inference; query embedding p50 2.8 ms. |

The hybrid and BGE rows come from two hybrid runs and one BGE run against the pinned model installed through the `memory` tool `model-install` action. Embedding the 88 documents takes about 0.8 s and produces a 147 KB vector cache. A 1000-document corpus (8 MB of text) indexes in 0.44 s into 2.7 MB, answers queries in 2.4 ms at p50, and applies a single-document update in 84 ms. Latency varies with machine load; repeated runs of the same variant differed by up to 7x.
