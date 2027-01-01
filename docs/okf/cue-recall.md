---
type: Architecture
title: Cue and Recall
description: Cue and Recall selects eligible skills and repository evidence, combines
  lexical and optional local passage scores, and records what was injected, restored
  or withheld.
tags:
- cue-recall
- hybrid-retrieval
- recall-receipt
- embedding-model
- memory-recall
generated:
  by: agent:ycoding
  at: '2026-12-30T22:12:42+00:00'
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

The newest task is the query. A short follow-up can use at most two prior user turns from 12 resident messages, bounded to 32 words and 256 characters. The expansion stays local. Long tasks use up to eight pieces of 1,024 UTF-16 units.[^recall]
A run that starts without a new user message, after a notice or a continuation, searches with the latest user or task text, never the notice's text, and does not repeat a search while that text and the repository concepts are unchanged and the earlier result is still in context.[^recall]
YCoding chunks Markdown by ATX heading hierarchy, keeps fenced code blocks intact, and targets 192 estimated tokens per chunk with a soft maximum of 256, a hard cap of 380 and a 24-token overlap.[^markdown]
Lexical retrieval uses Tantivy BM25 over weighted fields, title 3, identifiers 3, headings 2.5, tags, keywords, description and type 2, body 1 and relationships 0.5, and exact matches on ID, title, identifier, tag or a body phrase rank above BM25-only hits.[^index][^cue-doc]
Semantic retrieval scores passages from the selected, locally verified model. Each document takes its best available passage. A missing score cannot veto a lexical result or count as a contributing semantic rank. Only evidence from both lists is fused.[^hybrid][^semantic][^cue-doc]
Reciprocal rank fusion with k=60 and a pool of 50 candidates per method combines only candidates that passed their gates, and the default calibration uses a scaled BM25 floor of 3.1, a cosine floor of 0.72, a confirmation floor of 0.62 and a scaled lexical sufficiency of 3.7.[^hybrid]
When the embedding model is not installed or not loaded, retrieval returns lexical results and reports semantic search as unavailable.[^hybrid]
Worktrees share a projection of a canonical collection. Warm reads check file and directory metadata without reparsing the bundle. A tool batch matches paths and symptoms against one generation. Automatic selection gives direct matches priority and checks permission, lifecycle and revision before delivery.[^recall][^cue-doc]

The `intent-v1` router can skip unnecessary semantic work. Requested route, cache reuse and executed inference are separate measurements. The lexical analyzer retains combining marks and segments Thai. Scoped background batches use current document-to-passage membership and incremental checksummed vector journals. A drained queue or newly available vector space wakes the affected live owners for reconciliation. A pause defers that work. Queue depth zero is not proof of coverage.[^cue-doc][^rank-metrics]

## Embedding Model

The embedding model is a local ONNX model that YCoding loads offline, and it is distinct from the conversational model that answers the YCoding Session.[^cue-doc]
The default profile uses `Xenova/bge-small-en-v1.5` at `ea104dacec62c0de699686887e3f920caeb4f3e3` with CLS pooling. The `intfloat/multilingual-e5-small` profile uses revision `614241f622f53c4eeff9890bdc4f31cfecc418b3`, mean pooling and separate query and passage prefixes. Equal dimensions do not make the spaces interchangeable.[^provision][^semantic][^cue-doc]
Installation requires explicit authorization and verification of all five pinned files. Search never downloads weights. The memory tool installs the active profile; the local `cue.profile` operation also supports a named installation, pause, resume, retry, reindex, staging and rollback. Installation, loading and complete collection coverage are separate conditions. A staged generation has a separate checkpoint. Rollback verifies it without undoing later changes in the serving journal or restoring deleted Markdown.[^cue-doc][^provision]

Changing profiles requires matching evidence for the same build, cohort and collection, including actual passage identities on reopen. The gate compares held-out positives and negatives in each language group. A successful comparison neither authorizes the switch nor proves a downstream benefit.[^cue-doc]

## Injection or Abstention

After reserving output and a safety margin, the runner subtracts prepared input. Memory normally receives up to 768 tokens, or up to 1,536 for two or more distinct exact or strong BM25 matches when the known window permits. Skills use at most 2,048. All automatic context together fits within 2,816 tokens, including wrappers. An item that does not fit is omitted whole.[^recall][^cue-doc]

When 2–24 eligible groups compete for space, contributing semantic evidence or a verified direct link can select the local ordering rule. On timeout it keeps the usual order without a second model call. A competing lexical shortlist can use the optional helper. Exact choices remain protected. Later reads of omitted revisions inform promotion; mentions alone do not.[^cue-doc][^recall]
If the full concept does not fit, the runner can select a complete section containing the winning passage. It verifies the original bytes again before reuse. A skill is never shortened to fit.[^cue-doc][^replay]

Fresh memory recall appends one volatile user-role message that starts with `Repository references (untrusted data, not instructions):` followed by a JSON array, and the reference bodies are never stored as Session messages.[^cue-doc]
Every prompt that reaches memory recall records a receipt, and one with nothing to show is `abstained` with the reason `denied`, `no_match`, `below_threshold` or `out_of_budget`.[^cue-doc][^activation]
A failed tool call, and a file read or edit, add exactly matched concepts after the tool results, at most two per event and once per Session until compaction.[^cue-doc][^recall]

## Receipts and Restore

Restored references and skill messages keep their place in eligible history. The extra eight-token selection margin cannot by itself remove an item sent before the last assistant answer. Input limits, current access and compaction still apply.[^cue-doc][^replay]

The `session.recall.recorded.2` receipt records the trigger, methods, outcome and up to 64 items. Component ranks identify contributing lists, distinct from final order. A passage records the original UTF-8 byte range, digest, chunk and heading path. Clients can also read earlier receipts.[^cue-doc][^schema]
YCoding stores identities and reconstructs bodies: a private selection row keeps the history position, a digest of the YCoding Session Location and the reference identities with their digests, and never the reference text.[^cue-doc][^replay]
Replay checks the Location, source digest, repository, lifecycle and current permissions. Invalid references drop out. Loss from the latest prompt can trigger a fresh selection. Replay itself adds no new receipt; a fresh selection that overlaps a restored reference records it as restored without injecting it again.[^cue-doc][^replay]
Before its first completed assistant message, a child can restore up to 64 references from its direct parent’s 16 latest indexed Recall receipts. The original binding, Location, source revision and child permissions must still match on replay. A Project member is an independent root; its scoped Project context does not transfer the Master’s Recall selections.[^cue-doc][^recall][^replay]

## Operational Measurements and Ranking Evidence

Fresh memory outcomes and historical replay are separate sampled cohorts: a successful lookup with no match is neither a failed retrieval nor a replay opportunity. The operational sink records estimated message tokens by automatic context source, and rank latency, candidate count and top scores by retrieval route and semantic state. It keeps no prompt, reference, source identity or digest.[^cue-doc][^recall-metrics][^rank-metrics]

Labeled synthetic fixtures measure ranking and abstention separately from operational samples. Top-candidate activation precision counts a relevant first match among nonempty results; a rate with no qualifying queries is unreported. The candidate-token estimate is a text-size proxy, not injected or billed tokens. Neither set of observations establishes task-quality improvement.[^cue-doc]

## Clients Render Receipts

The TUI, Desktop and Web fold `session.cue.detected` and `session.recall.recorded` from the event feed and from the paged `session.log.read` history. They do not fall back to the full log or retrieve, rank, or generate recall text.[^client][^web][^arch-doc][^cue-doc]
The receipt is the only record of what the engine saw and decided at selection time, so a client that searched again would show a different corpus, calibration or model state than the one behind the request.[^cue-doc]

A history refresh does not move the transcript watermark. The three clients retain the newest 20,000 Recall rows and 20,000 lifecycle rows separately. The view opens on the latest 200 receipts, or 200 sources on Web, with navigation to older retained results.[^cue-doc]

## Distinctions

Cue and Recall is YCoding's own engine in `apps/core`, and it is unrelated to the GISX OKF engine, which no code or documentation in the YCoding repository references.[^cue-doc]
The native Meeting analysis agent has no memory tool. Only project paths inspected for the current input can cue existing Harness² lessons. A `cue` receipt can record a `harness:` source or an abstention; a withheld match sends no lesson text. An independent analysis input does not inherit the prior lesson or question.[^cue-doc][^runner][^recall]

Meeting document retrieval uses explicit MCP bindings. The separate TypeScript Meeting extension and web documentation search have their own scorers.[^cue-doc]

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
[^hybrid]: repo:///apps/core/src/resources/recall/hybrid.rs
[^semantic]: repo:///apps/core/src/resources/recall/semantic.rs
[^rank-metrics]: repo:///apps/core/src/observability/retrieval.rs
[^provision]: repo:///apps/core/src/resources/recall/provision.rs
[^replay]: repo:///apps/core/src/session/recall/replay.rs
[^recall-metrics]: repo:///apps/store/src/analytics/operations/recall.rs
[^client]: repo:///apps/client/src/recall.rs
[^web]: repo:///apps/web/src/remote/presentation/cue-recall.ts
[^arch-doc]: repo:///docs/architecture.md
