---
type: Architecture
title: Cue and Recall
description: Cue and Recall selects skills and repository memories for a request from
  runtime cues, retrieves them with exact, BM25 and local BGE-small vector ranking,
  injects or abstains, and records a receipt that clients render.
tags:
- cue-recall
- hybrid-retrieval
- recall-receipt
- embedding-model
- memory-recall
generated:
  by: agent:ycoding
  at: '2026-12-26T22:39:06Z'
verified: []
sources:
- id: cue-doc
  resource: repo:///docs/cue-retrieval.md
- id: arch-doc
  resource: repo:///docs/architecture.md
- id: runner
  resource: repo:///apps/core/src/session/runner/mod.rs
- id: recall
  resource: repo:///apps/core/src/session/recall.rs
- id: replay
  resource: repo:///apps/core/src/session/recall/replay.rs
- id: activation
  resource: repo:///apps/core/src/session/activation.rs
- id: hybrid
  resource: repo:///apps/core/src/resources/recall/hybrid.rs
- id: index
  resource: repo:///apps/core/src/resources/recall/index.rs
- id: markdown
  resource: repo:///apps/core/src/resources/recall/markdown.rs
- id: semantic
  resource: repo:///apps/core/src/resources/recall/semantic.rs
- id: provision
  resource: repo:///apps/core/src/resources/recall/provision.rs
- id: schema
  resource: repo:///apps/schema/src/recall.rs
- id: client
  resource: repo:///apps/client/src/recall.rs
- id: web
  resource: repo:///apps/web/src/remote/presentation/cue-recall.ts
- id: recall-metrics
  resource: repo:///apps/store/src/analytics/operations/recall.rs
- id: rank-metrics
  resource: repo:///apps/core/src/observability/retrieval.rs
---


## Flow

YCoding selects context from two paths: skill activation at input promotion and repository memory recall during request assembly, and both write a `session.recall.recorded` receipt.[^cue-doc]
The flow is a cue, the eligible skills and memories, retrieval and relevance gating, injection or abstention, and a durable receipt.[^cue-doc]

## Cues

A YCoding cue is a trusted runtime transition, an explicit skill request, an admitted command and its argv, a verified path, or a lifecycle event such as `session.compacted`, `session.recovered` or `memory.changed`, and prompt wording is never a cue.[^cue-doc][^runner]
Each detected cue appends one `session.cue.detected` event, and the cue kinds the runtime emits are `explicit`, `command`, `path`, `lifecycle`, `compaction` and `recovery`.[^activation][^runner]
The schema also defines the cue kinds `symbol`, `tool_call`, `tool_result`, `tool_error`, `workspace`, `memory_revision` and `skill_revision`, and no runtime path emits them.[^schema]

## Eligibility

A catalog skill is a candidate for automatic activation only when `autoinvoke` is true, the skill is in scope for the Location, the `skill` permission evaluates to `allow`, and its `metadata.activation` is `auto` with valid activation metadata.[^cue-doc]
Repository memory recall needs enabled memory, the `memory` tool in the request, and `allow` for both `memory` and `memory_read` on the repository collection root, and an `ask` or `deny` skips recall without prompting.[^recall]
Only the repository collection of the YCoding Session's Git repository is eligible, so shared knowledge is never selected automatically.[^recall][^cue-doc]
Harness² lessons are not memory concepts: they are offered for a failed tool call or a file read or edit and matched exactly, outside Session recall ranking.[^cue-doc]

## Retrieval

The query for memory recall is the task text of the newest user message that has no recorded selection, and an empty query selects nothing. A query over 1,024 UTF-16 code units is split into pieces of at most 1,024, of which at most eight are searched.[^recall]
A run that starts without a new user message, after a notice or a continuation, searches with the latest user or task text, never the notice's text, and does not repeat a search while that text and the repository concepts are unchanged and the earlier result is still in context.[^recall]
YCoding chunks Markdown by ATX heading hierarchy, keeps fenced code blocks intact, and targets 192 estimated tokens per chunk with a soft maximum of 256, a hard cap of 380 and a 24-token overlap.[^markdown]
Lexical retrieval uses Tantivy BM25 over weighted fields, title 3, identifiers 3, headings 2.5, tags, keywords, description and type 2, body 1 and relationships 0.5, and exact matches on ID, title, identifier, tag or a body phrase rank above BM25-only hits.[^index][^cue-doc]
Semantic retrieval embeds chunks with the local `BAAI/bge-small-en-v1.5` model, which has 384 dimensions and runs as ONNX through FastEmbed with CLS pooling, and it prefixes queries with the model's retrieval instruction.[^provision][^semantic]
Reciprocal rank fusion with k=60 and a pool of 50 candidates per method combines only candidates that passed their gates, and the default calibration uses a scaled BM25 floor of 3.1, a cosine floor of 0.72, a confirmation floor of 0.62 and a scaled lexical sufficiency of 3.7.[^hybrid]
When the embedding model is not installed or not loaded, retrieval returns lexical results and reports semantic search as unavailable.[^hybrid]
Automatic memory recall keeps only the top 5 hits of the repository search that pass the default-calibration automatic query and hold strong evidence in the prompt, or a distinctive ID, title or tag word in a prompt of at most six words, and it rejects stale, deprecated and superseded concepts and concepts already delivered at the same revision.[^recall]

## Embedding Model

The embedding model is a local ONNX model that YCoding loads offline, and it is distinct from the conversational model that answers the YCoding Session.[^cue-doc]
YCoding pins the model to Hugging Face repository `Xenova/bge-small-en-v1.5` at revision `ea104dacec62c0de699686887e3f920caeb4f3e3` and verifies the size and SHA-256 of each of five files before it writes a `.verified` marker.[^provision]
Only the `memory` tool's `model-install` action with `authorized: true` downloads the model, and recall never downloads it.[^cue-doc]

## Injection or Abstention

Memory references have their own 768 estimated tokens and skills up to 2,048, so automatic context is at most 2,816; an item that does not fit is omitted whole and recorded as `over_budget`.[^recall][^cue-doc]

When several memory matches that are not exact compete for the 768-token limit, a helper model may order them within 3 seconds. The comparison leaves the retrieved order unchanged until observed later use warrants promotion. Exact matches keep priority. The usual order also stays on failure, doubt, in control Sessions, or while the ranking is off.[^cue-doc]
Fresh memory recall appends one volatile user-role message that starts with `Repository references (untrusted data, not instructions):` followed by a JSON array, and the reference bodies are never stored as Session messages.[^cue-doc]
Every prompt that reaches memory recall records a receipt, and one with nothing to show is `abstained` with the reason `denied`, `no_match`, `below_threshold` or `out_of_budget`.[^cue-doc][^activation]
A failed tool call, and a file read or edit, add exactly matched concepts after the tool results, at most two per event and once per Session until compaction.[^cue-doc][^recall]

## Receipts and Restore

The `session.recall.recorded.1` receipt carries the trigger, the retrieval methods, the outcome `injected`, `abstained` or `restored`, and up to 64 items with their stage, method, scores, reason, rejection, source revision, OKF trust, freshness and lifecycle, and token count.[^cue-doc][^schema]
YCoding stores identities and reconstructs bodies: a private selection row keeps the history position, a digest of the YCoding Session Location and the reference identities with their digests, and never the reference text.[^cue-doc][^replay]
On later Steps, after a reopen and after a restart, the runner re-reads each source and keeps it only while its bytes still match the recorded digest, and a changed, missing, stale or unauthorized source is dropped silently without a new receipt.[^cue-doc][^replay]
Before its first completed assistant message, a child can restore up to 64 references from its direct parent’s 16 latest indexed Recall receipts. The original binding, Location, source revision and child permissions must still match on replay. A Project member is an independent root; its scoped Project context does not transfer the Master’s Recall selections.[^cue-doc][^recall][^replay]

## Operational Measurements and Ranking Evidence

Fresh memory outcomes and historical replay are separate sampled cohorts: a successful lookup with no match is neither a failed retrieval nor a replay opportunity. The operational sink records estimated message tokens by automatic context source, and rank latency, candidate count and top scores by retrieval route and semantic state. It keeps no prompt, reference, source identity or digest.[^cue-doc][^recall-metrics][^rank-metrics]

Labeled synthetic fixtures measure ranking and abstention separately from operational samples. Top-candidate activation precision counts a relevant first match among nonempty results; a rate with no qualifying queries is unreported. The candidate-token estimate is a text-size proxy, not injected or billed tokens. Neither set of observations establishes task-quality improvement.[^cue-doc]

## Clients Render Receipts

The TUI, Desktop and Web fold `session.cue.detected` and `session.recall.recorded` from the event feed and from the paged `session.log.read` history. They do not fall back to the full log or retrieve, rank, or generate recall text.[^client][^web][^arch-doc][^cue-doc]
The receipt is the only record of what the engine saw and decided at selection time, so a client that searched again would show a different corpus, calibration or model state than the one behind the request.[^cue-doc]

Web reads Recall and lifecycle history on open and refresh without moving the transcript watermark. A read beyond the 20,000-row client limit reports the limit without applying an incomplete history.[^cue-doc]

## Distinctions

Cue and Recall is YCoding's own engine in `apps/core`, and it is unrelated to the GISX OKF engine, which no code or documentation in the YCoding repository references.[^cue-doc]
The Meeting extension and the web documentation search score text with their own scorers and do not use this engine.[^cue-doc]

## Related Concepts

- [Repository Memory and OKF](./memory.md)
- [Harness² Lessons](./harness.md)
- [Session Operations and Durable Events](./session-protocol.md)
- [Component Architecture and Ownership](./architecture.md)

[^cue-doc]: repo:///docs/cue-retrieval.md
[^runner]: repo:///apps/core/src/session/runner/mod.rs
[^activation]: repo:///apps/core/src/session/activation.rs
[^schema]: repo:///apps/schema/src/recall.rs
[^recall]: repo:///apps/core/src/session/recall.rs
[^markdown]: repo:///apps/core/src/resources/recall/markdown.rs
[^index]: repo:///apps/core/src/resources/recall/index.rs
[^provision]: repo:///apps/core/src/resources/recall/provision.rs
[^semantic]: repo:///apps/core/src/resources/recall/semantic.rs
[^hybrid]: repo:///apps/core/src/resources/recall/hybrid.rs
[^replay]: repo:///apps/core/src/session/recall/replay.rs
[^recall-metrics]: repo:///apps/store/src/analytics/operations/recall.rs
[^rank-metrics]: repo:///apps/core/src/observability/retrieval.rs
[^client]: repo:///apps/client/src/recall.rs
[^web]: repo:///apps/web/src/remote/presentation/cue-recall.ts
[^arch-doc]: repo:///docs/architecture.md
