# Cue & Recall

This page is the canonical description of Cue & Recall: how the runtime selects skills and repository memories for a model request, and how the retrieval engine in `apps/core/src/resources/recall` ranks candidates for that selection. "Cue & Recall" is the product name. Source code uses five terms. A `cue` is a trusted runtime transition that can activate a skill. `recall` is the selection step and its durable receipt. A `selection` is the set of references chosen for one prompt. A `slot` marks where a recorded selection returns in a later request. A `reference` is one injected memory or skill body.

[Workspace knowledge memory](./memory.md) defines OKF concepts and who may write them. [Recursive harness adaptation](./harness.md) defines experiences. [Durable admission](./runtime.md#durable-admission) describes how clients present receipts.

## Flow

Two paths select context. Skill activation runs when the runner promotes admitted input and writes durable Skill messages. Repository memory recall runs while the runner assembles each request and adds a volatile user-role reference message. Both paths write `session.recall.recorded`.

```mermaid
flowchart TD
    subgraph SkillPath["Skill activation at input promotion"]
        S1["Cue: explicit, command, path, lifecycle, compaction, recovery"] --> C["session.cue.detected"]
        S1 --> S2["Eligible skills: autoinvoke, activation auto, skill allow"]
        S2 --> S3["Cue match, then implicit ranking"]
        S3 --> S4{"Active, conflicting or over budget"}
        S4 -->|no| S5["Durable Skill message: injected"]
        S4 -->|yes| S6["Rejected item"]
    end
    subgraph MemoryPath["Repository memory during request assembly"]
        M1["Query: newest prompt without a selection"] --> M2["Eligible: repository OKF concepts, memory and memory_read allow"]
        M2 --> M3["Retrieval: exact, Tantivy BM25, BGE vectors, RRF, relevance gates"]
        M3 --> M4{"Any candidates"}
        M4 -->|none| M5["Abstain: receipt with a reason, empty selection row"]
        M4 -->|some| M6{"Current, new and within budget"}
        M6 -->|some pass| M7["Volatile reference message: injected"]
        M6 -->|none pass| M8["Abstained with a reason"]
    end
    Exp["Harness lessons: their own store"] --> G["Matched by tool failure or path"]
    S5 --> R["session.recall.recorded receipt"]
    S6 --> R
    M7 --> R
    M8 --> R
    M5 --> Row["session-recall selection row"]
    M7 --> Row
    M8 --> Row
    Row --> Later["Later Steps, reopen, restart"]
    S5 --> Later
    Later --> Check{"Recorded digest, access and lifecycle still valid"}
    Check -->|yes| Restore["Restore at recorded position"]
    Check -->|no| Drop["Silent drop"]
    Drop -->|latest prompt| M3
```

1. Cues come from runtime transitions, never from prompt wording. Prompt admission stores each input's command argv and verified paths in the process-local `command_cues()` map. Compaction, managed-task recovery and committed `memory` tool changes store lifecycle cues for `session.compacted`, `session.recovered` and `memory.changed`. `cue_match` maps these to the cue kinds `compaction`, `recovery`, `lifecycle` (which also covers `memory.changed` and `session.input.promoted`), `path` and `command`. An explicit skill request records `explicit`. Each detected cue appends one `session.cue.detected` event. The schema also defines the cue kinds `symbol`, `tool_call`, `tool_result`, `tool_error`, `workspace`, `memory_revision` and `skill_revision` and the abstention `offline`; no runtime path emits them. Source: `apps/core/src/session/runner/mod.rs` (`cue_match`).
2. Skill activation runs when the runner promotes admitted inputs, and again for stored lifecycle cues when no input is waiting. Explicit selections and `$<skill id>` mentions in the task text take precedence. Without them, a catalog skill is a candidate only when `autoinvoke` is true, the skill is in scope for the Location, `skill` evaluates to `allow` and its `metadata.activation` is `auto` with valid activation metadata. Cue matches come first, then implicit ranking over the joined task text of the promoted inputs. Source: `apps/core/src/session/runner/mod.rs` (`resolve_requested_skills`).
3. Implicit skill ranking sends an implicit query restricted to skills, so documents with manual activation never match. A ranked skill is kept only on strong evidence: the whole prompt is one of its tags and not only common words, the prompt contains its name or a two-word phrase from its description or keywords, or two distinctive words of it. A distinctive word is not a common word and appears in at most three documents of the catalog; a semantic or fused match also counts. At most one new ranked skill is loaded per prompt; every skill whose declared event, command or path cue matched is loaded as well. An already active skill is recorded as `duplicate`, a conflicting skill as `conflict`, and a skill that exceeds the remaining 2,048 estimated tokens as `over_budget`. Each selected skill becomes a durable Skill activation message. Source: `apps/core/src/session/skill.rs` (`ranked_implicit`) and `apps/core/src/resources/recall/evidence.rs`.
4. Memory recall runs during request assembly for every Step. It starts a fresh selection only for the newest user message that has no recorded selection row and no `time.consumed`. Older user messages with a recorded selection become slots (see [Receipts and restore](#receipts-and-restore)). A run without a new user message is searched as item 13 describes. Source: `apps/core/src/session/runner/mod.rs` (`run_steps`).
5. Search starts with the newest user task, or just the delegated task for a child. For a short follow-up such as “still flickering” or “ทำต่อ”, the runner can use the last specific task in up to 12 resident messages and two earlier user turns. It takes at most 32 words and 256 characters. It does not fetch older history, copy a parent conversation or change the message sent to the model. A new task stands on its own. An ambiguous continuation without a usable prior task abstains. An empty query selects nothing. A query over 1,024 UTF-16 units is split at line or sentence ends into pieces of at most 1,024 units; at most eight are searched (the first, the last and those with the most paths, symbols and error lines), and each concept keeps its best score under the same gates. Source: `apps/core/src/session/recall.rs` (`Context::append`) and `apps/core/src/resources/recall/evidence.rs` (`pieces`).
6. Memory recall requires the `memory` tool in the request, enabled memory, and an `allow` evaluation for both `memory` and `memory_read` on the repository collection root. An `ask` or `deny` skips recall without prompting. It reads the repository collection only, so shared knowledge is never selected automatically. Permissions and memory state are checked again after the search. Source: `apps/core/src/session/recall.rs` (`Context::append`).
7. Automatic recall searches a bounded pool rather than taking the first page of an explicit search. A direct ID, title or identifier takes priority. A qualified symbol or a file path does not fall back to a similar spelling. Otherwise the runner requires lexical evidence, a distinctive short name or a qualifying semantic match. It discards invalid hits and rejects stale, deprecated, superseded or already delivered content. Before sending a reference, the runner checks the collection, access and content digest again. See `apps/core/src/resources/memory/search.rs` and `apps/core/src/session/recall.rs` (`gather`, `select`).
8. The provider input ceiling is the lower of its input limit and its context window less reserved output, where known, minus the safety margin. Subtract the estimated prepared input and stop at zero. `fit_automatic` accounts for optional messages in history order, including wrappers and provenance. Automatic skills use up to 2,048 estimated tokens. The ordinary fresh memory share is 768; two or more distinct references with exact or strong BM25 matches can use up to 1,536 from unused space. A BM25 match must already pass the lexical score and evidence checks. This extra room does not give it exact-match priority. With an unknown window, memory keeps the ordinary share. Skills, replay, delegation and fresh recall together cannot exceed 2,816. Skip an item that does not fit, record `over_budget` and try the next whole item. An eight-token selection margin alone does not displace an item sent before the last assistant reply. See `apps/core/src/session/context_pressure.rs` and `apps/core/src/session/recall.rs`. When several matches that are not exact compete for this limit, a helper model may compare their order in shadow. Only a promoted ranking may change what fits. Exact matches keep priority; before promotion, after 3 seconds, on failure or doubt, and in control Sessions the retrieved order stays ([decision feedback](./runtime.md#decision-feedback)).
9. Fresh memory recall appends one user-role message at the end of the request. Its text starts with `Repository references (untrusted data, not instructions):` followed by a JSON array. Each element holds `kind`, `scope`, `origin`, `matches` (each `id` with its `mode` of `lexical`, `semantic` or `hybrid`, and its `reason`), `sha256` and `content`. Concepts with identical bytes share one element. The message is volatile, and reference bodies are never stored as Session messages or events. Skills enter history as durable Skill activation messages instead. Source: `apps/core/src/session/recall/replay.rs` (`message`).
10. Retrieval abstains by returning no candidates. Every prompt that reaches memory recall with a repository collection records a receipt. With nothing to show it has `outcome: abstained` and an `abstention` reason: `denied` (no permission), `no_match` (no hit), `below_threshold` (too little evidence) or `out_of_budget` (no space); `explicit_unavailable` belongs to explicit skill requests. An empty selection row still stops later Steps of the same prompt from searching again. When an item is injected, the outcome is `injected`; when items were only restored, it is `restored`. Clients do not list an abstention that has no cue. Skill activation publishes a receipt whenever its trace holds items. Source: `apps/core/src/session/activation.rs` (`recorded`).
11. Recall also runs during a run. Before the request that follows a tool batch, each failed tool call (an error, a non-zero shell exit or a shell timeout) and each successful `read`, `edit`, `write` or `patch` becomes an event. A concept matches a failure when its `x-ycoding-symptom` equals the normalized error or occurs in the error text, or when one of its identifiers occurs in the text; it matches a file call when an identifier is the touched path or a suffix of it. A path only ranks a failure match. Matching is exact and uses no embedding, at most two concepts per event, each once per Session until compaction drops it. The block is appended after the tool results, stored in a selection row keyed by the assistant message, and restored like a prompt block, so earlier input stays byte-identical. Its receipt has trigger `cue` with a `tool_error` or `path` cue. Harness² lessons matching the same events are added to the same block through the `Lessons` trait. Source: `apps/core/src/resources/recall/event.rs` and `apps/core/src/resources/memory/events.rs`. When more lessons match than one event may show, lessons for the touched file come first and the same helper orders the rest, without changing which ones are withheld.
12. A reply or tool call naming an ID or identifier gives a mention signal. It does not change retrieval order or establish that a task succeeded because of the reference. The runner keeps [decision feedback](./runtime.md#decision-feedback) separate from lexical and semantic scores.
13. A run that starts without a new user message, such as after a child or shell notice, a goal continuation, queued Project input or a restart continuation, searches with the Session's latest user text, which in a child Session is its delegated task. The notice's own text is never searched. The newest synthetic message after the last reply or user message starts it. Thresholds, the memory token share, permissions and the receipt are those of a prompt, and an injected receipt carries a `lifecycle` cue with the subject `run without a new message`. A selection row records a digest of the searched text and the repository concepts, so the same text over unchanged concepts is not searched again and gets no second receipt. A concept still in context is not shown again; after compaction drops it, the next such run may bring it back. The block is appended after the notice and restored like a prompt block, so earlier input stays byte-identical across a restart. A Session with no user or task text does nothing. Harness² lessons are not searched this way. Source: `apps/core/src/session/runner/mod.rs` (`run_steps`) and `apps/core/src/session/recall.rs` (`Context::append_again`).

## Receipts and restore

An inspected [Meeting review](./meeting-intelligence.md#engineering-review) uses a `cue` receipt in the analysis Session when the Recall service is present. The runner binds the host's authorized project paths to the current input ID only. It asks for matching [Harness² lessons](./harness.md#delivery), not repository memories: the analysis request has no `memory` tool. The receipt can report an injected `harness:<id>`, `no_match` when nothing was shown, `out_of_budget` for an oversized candidate or `offline` when no lesson source is installed. A withheld-only match contributes no text or injected item. The next independent analysis input does not inherit the earlier question or lesson.

The runtime stores identities and reconstructs bodies. A receipt and a selection row hold IDs, revisions (`sha256:` digests), scores, reasons and positions, never reference text. A restore reads each source again and keeps it only while the bytes still match the recorded digest. Memory has no revision history, so a concept edited after selection cannot be restored and drops out. A skill in a delegated block is re-resolved from the catalog and compared by the SHA-256 of its instructions. A skill the Session activated for itself is not reconstructed: it is a durable Skill message in history.

`session.recall.recorded.1` stores these fields:

- `sessionID`
- `key`
- `trigger`: `prompt`, `cue`, `explicit`, `compaction`, `recovery` or `delegation`
- optional `cueID`
- `methods`
- `outcome`
- optional `abstention`, including `denied` when `memory` or `memory_read` is not allowed
- `items`, at most 64
- `elapsedMs`
- `injectedTokens`
- optional `budgetTokens`, omitted for explicit loads

Each item records:

- `kind`: `memory` or `skill`
- `id`
- `stage`: `candidate`, `rejected`, `selected`, `injected` or `restored`
- `method`: `explicit`, `cue`, `exact`, `bm25`, `semantic` or `rrf`
- `scores`: `bm25`, `semantic`, `rrf` and `rank`
- `reason`
- `rejection`
- `source` with `id` and `revision`
- `okf`: `type`, `trust`, `freshness` and `lifecycle`
- `tokens`
- `activationMessageID`

Memory items use `source.id` `memory:repository/<id>` and `source.revision` `sha256:<digest>`. OKF `trust` is `trusted` or `unverified`, `freshness` is `fresh`, `stale` or `unknown`, and `lifecycle` is `active`, `draft`, `deprecated`, `superseded`, `archived` or `unknown`. The `key` is a SHA-256 over the recording identity, trigger, cue and each item's kind, ID, revision and stage. A `recall-once` marker in the same transaction makes a repeated append a no-op. Sources: `apps/schema/src/session_event.rs` (`RecallRecorded`), `apps/core/src/session/activation.rs` (`recorded`, `append_once`), `apps/core/src/session/recall.rs` (`memory_item`).

`session.cue.detected.1` stores `sessionID`, `cueID`, `kind`, an optional `subject` of at most 512 bytes, and an optional `messageID`. The cue ID is derived from the kind, subject and recording identity, and each cue ID is appended once. Source: `apps/core/src/session/activation.rs` (`detected`, `cue_id`).

The runner keeps each selection in a private key-value row `session-recall:<session>:<prompt>`, written in the same transaction as the receipt events. The row stores the history position (`after`), a digest of the Session Location and the reference blocks with their identities and digests. It never stores bodies. Source: `apps/core/src/session/recall/replay.rs` (`Selection::write`), `apps/core/src/session/activation.rs` (`record_recall_selection`).

On every later Step, and after reopen or restart, the runner reads the selection row of each resident user message. It inserts a slot at the recorded history position unless compaction covers that prompt. Restore drops the whole selection when the Location digest differs. Memory references additionally require the `memory` tool, `allow` for `memory` and `memory_read`, and an unchanged memory state. Each memory ID is re-read and must match its recorded digest, its repository origin and a current lifecycle (not stale, deprecated or superseded). A reference that fails any check is dropped without notice. When the newest prompt loses a memory reference this way, the runner ranks that prompt again. Replay writes no new receipt. When a fresh recall selects a reference that replay already restored, the new receipt records that item as `restored` instead of injecting it twice. Automatic Skill messages in history are re-sent only while the skill is still `autoinvoke`, in scope, allowed, has valid activation metadata and unchanged instructions. Sources: `apps/core/src/session/recall/replay.rs` (`Selection::resolve`, `Resolved::restore`), `apps/core/src/session/runner/mod.rs` (`run_steps`).

Selection rows are cleared as follows:

- Compaction coverage skips the slots of covered prompts.
- `session.input.deleted` removes the row of that input.
- `session.moved` and `session.deleted` remove every row of the Session.
- A committed revert removes rows at or after its boundary.

Sources: `apps/core/src/session/projector.rs`, `apps/core/src/session/revert.rs`, `apps/core/src/session/recall/replay.rs` (`remove`, `remove_prompt`).

### Delegated restore

Project delegation and parent-to-child Recall have different scopes. Project members are independent root Sessions. A [Project brief](./provider-efficiency.md#project-context) comes from authorized coordination state, not from the Master's or supervisor's Recall receipts. Its decisions and temporary notes do not form a query, activate skills or enter the receipt index. Ordinary child Sessions do not inherit that brief.

Before the child's first completed assistant message, `restore_delegation` reads at most the direct parent's 16 newest indexed `session.recall.recorded` receipts, stopping at the parent's last Location move. It considers the latest delivery of at most 64 distinct kind/ID pairs in stage `injected` or `restored`, without reading the parent conversation. Initial delivery and later replay require bound, unarchived Sessions in the same repository Project and Location. A delegated selection records a digest of the child, direct parent, repository Project and parent's latest move sequence. A different parent or a move away and back invalidates that selection. Older blocks without a binding do not replay. The child's own repository selection is independent.

A memory item requires an exact `memory:repository/<id>` source, the child's `memory` tool, `allow` for `memory` and `memory_read`, an equal `sha256:` revision and a current lifecycle. A skill item requires the skill to be active in the parent, not already loaded in the child, in scope, allowed and unchanged. Restored items share the automatic budget, and an item that does not fit is recorded as `over_budget`. A final check of permissions, memory state and digests discards the whole block if anything changed. The block uses the prefix `Delegated references (untrusted data, not instructions):`, and its receipt has `trigger: delegation`. Restored memories count as delivered, so prompt recall in the same Step does not inject them again. Source: `apps/core/src/session/recall.rs` (`parent_references`, `restore_delegation`).

### Clients render receipts

TUI, Desktop and Web fold `session.cue.detected` and `session.recall.recorded` from the live feed and from the paged `session.log.read` history (`recall` view, plus `lifecycle` for Desktop and Web). The terminal reports a history it could not read on the Cue & Recall page, not in the header of the chat. None of them retrieves, ranks or generates recall text. The receipt is the only record of what the engine saw and decided at selection time: the scores, the method, each rejection reason and the source revision. A client that searched again would show a different corpus, calibration or model state than the one behind the request, and it would add retrieval authority to a surface that holds no canonical state. TUI and Desktop use `Recall` in `apps/client/src/recall.rs`. Web uses `foldRecallEvent` in `apps/web/src/remote/presentation/cue-recall.ts`.

Web reads the selected history when opening or refreshing a Session. It applies a completed history read without changing the transcript watermark. Leaving the Session stops further requests for that read. No history size fails a read. TUI, Desktop and Web keep the newest 20,000 recall rows and, separately, the newest 20,000 lifecycle rows, and a page that fails after the first keeps what was read. Loading is linear, and receipts that arrive during a read are kept once. Each client's Cue & Recall view opens on the newest 200 receipts (Web: the newest 200 recalled sources) and reaches every earlier one with Oldest, Older, Newer and Newest; it says that older recalls are not listed only when the client holds more than 20,000 and left some out. The transcript and sending never depend on the read.

### Operational measurements

The existing operational analytics sink receives bounded samples, separate from Session receipts. It receives only fixed categories, counts, durations and estimated token sizes: no question text, reference text, IDs, paths, digests or other keys. Samples can be dropped or rate-limited. Counts describe captured opportunities, not an exhaustive inventory or an estimate of relevance.

| Metric | Observation |
| --- | --- |
| `recall_opportunity` | One sample for a committed fresh prompt selection: `ineligible` (tool, query, scope or authority gate), `out_of_budget`, `no_match` (no ranked hit), `below_threshold` (ranked hits but none passed automatic calibration), `rejected` (calibrated hits did not survive selection checks), `injected` or `failed`. A successful empty selection is not a failure and does not become a replay opportunity. |
| `recall_opportunity` | At the attempt boundary, `replay_delivered` or `replay_dropped` describes a request with at least one nonempty historical slot to resolve. It records delivery if any slot survives the source, authority and budget checks. A latest-prompt replay can be dropped and trigger a separate fresh selection. Neither kind of replay is a fresh opportunity. |
| `recall_micros` | Time for a fresh repository lookup and candidate gathering, including blocking-pool wait, but excluding replay, request fitting and the final authority recheck. Successful lookup with zero candidates counts as success. |
| `recall_context_tokens` | Per-request estimated tokens of the whole automatic context messages retained after fitting: `automatic_skill`, `replay`, `delegated` and `fresh_memory`. Absent categories emit no token sample. These estimates include message and provenance overhead, not provider token counts, cache usage or billing. |

Ranking samples distinguish the broad memory search, the automatic memory filter and implicit skill ranking. Each records the number returned and elapsed microseconds by semantic state: not needed, unavailable or used. Index synchronization records elapsed time for memory and skill indexes separately. Top BM25 scores are scaled by 1,000; cosine is encoded as `(score + 1) × 1,000`, so 1,000 denotes a measured zero. Missing scores produce no sample. Query embedding and vector scoring durations are recorded separately when attempted. The scoring pass counts eligible documents and those with a cached vector that supplied a score. No scoring pass means no coverage measurement. These are distributions of top scores over sampled searches, not a histogram of every candidate.

An observed abstention, restoration or injection does not establish whether the chosen reference was relevant or improved the next Step. Use labeled fixtures for those ranking measurements.

## Pipeline

The engine serves the `memory` tool's search action, automatic memory recall, and implicit skill selection. Its document kinds are `concept`, `skill` and `experience`. Memory concepts, including Experience-type concepts, are indexed as `concept` (`apps/core/src/resources/memory/retrieval.rs`, `project`).

1. Markdown chunking. `apps/core/src/resources/recall/markdown.rs` splits a document by ATX heading hierarchy and keeps fenced code blocks intact. Each chunk carries the document title, path context and heading breadcrumb. Chunks target 192 estimated tokens, with a soft maximum of 256, a hard cap of 380 and a 24-token overlap when an oversized block is split. Chunks with an identical normalized hash, or with token-set Jaccard similarity of 0.90 or more, are deduplicated. `positive_description` strips the first sentence-initial `Not for` or `Do not use for` clause and everything after it from skill descriptions.
2. Lexical search. Tantivy indexes weighted text fields: `title` 3.0, `headings` 2.5, `tags` 2.0, `keywords` 2.0, `identifiers` 3.0, `description` 2.0, `doc_type` 2.0, `relationships` 0.5 and `body` 1.0. Single-token keywords are indexed as terms. Multi-word keywords match only as contiguous phrases, boosted by `2.0 × min(phrase length, 4)`. The `cue` analyzer, revision `a4`, applies NFC normalization and lowercasing. It splits tokens on characters other than letters, digits and `_`, and drops tokens longer than 64 bytes. It drops purely numeric tokens of one or two ASCII digits and removes English stopwords, including `use`, `used` and `using`. Exact matches rank in the order ID, title, identifier, tag, then body phrase, and all of them rank above BM25 hits.
3. Semantic search. Chunk texts are embedded without a query instruction. The vector cache L2-normalizes each vector and keys it by chunk hash in `<data>/recall/vectors.bin`, tagged with the model id and revision. The whole-document fallback text (title, description, tags and body) is cut at 2,000 characters. Queries are prefixed once with `Represent this sentence for searching relevant passages: ` and normalized the same way. A document's semantic score is the highest cosine similarity over its chunks, falling back to a whole-document vector. When a retriever's documents change, the cache evicts its unused chunk vectors unless another retriever still uses them.
4. Gating and fusion. Filters for kind, scope, exact raw tag, document type, implicit eligibility and evaluation time are Tantivy query clauses, applied before scoring. BM25 hits must reach the scaled `bm25_floor`. An implicit multi-term query also needs at least two matched terms or a full keyword phrase. An implicit query runs semantic verification whenever a non-exact BM25 hit remains or no exact match exists. A non-implicit query runs semantic search only when it has no exact match and its top BM25 score is below the scaled `lexical_sufficient`. When semantic search runs on a query with a positive `bm25_floor`, a non-exact BM25 hit whose cosine similarity is below `semantic_confirm_floor` is dropped. Standalone semantic hits need `cosine_floor`. Reciprocal rank fusion (RRF, `k = 60`) combines only candidates that passed their gates. Active documents sort before inactive ones, exact matches before other methods, then by score and ID. When no candidate passes, the result is empty.

Implicit skill selection is the only implicit caller. Automatic memory recall applies its own exact, lexical and semantic evidence tests to the candidate pool. It skips query embedding when lexical evidence suffices. When the model is not ready, retrieval returns lexical results and reports `Signals.semantic = Unavailable`. Every result also carries the query term count, matched terms, top and second BM25 scores and top cosine. Source: `apps/core/src/resources/recall/hybrid.rs` (`Retriever::search_with`).

## Calibration

`Calibration` holds the thresholds. Defaults:

| Field                    | Default | Meaning                                                                   |
| ------------------------ | ------- | ------------------------------------------------------------------------- |
| `bm25_floor`             | 3.1     | Minimum BM25 score for a lexical candidate, before corpus scaling.        |
| `cosine_floor`           | 0.72    | Minimum cosine similarity for a standalone semantic candidate.            |
| `semantic_confirm_floor` | 0.62    | Minimum cosine similarity required to confirm a non-exact BM25 candidate. |
| `lexical_sufficient`     | 3.7     | Non-implicit BM25 score above which semantic search is skipped.           |
| `rrf_k`                  | 60      | Reciprocal rank fusion constant.                                          |
| `pool`                   | 50      | Candidates taken from each method before fusion.                          |

`bm25_floor` and `lexical_sufficient` are multiplied by `ln(1 + (max(N, 2) - 0.5) / 1.5)` for an index of `N` documents. A `bm25_floor` of 0 disables the lexical floor, the two-term rule and semantic confirmation. The `memory` tool's visible search ranking uses that setting. A calibration with `bm25_floor: 0`, `cosine_floor: -1` and a very large `lexical_sufficient` yields a ranked list without abstention, and the benchmark uses it for the `ranked` rows.

## Query and selection

A `Query` carries the text, a `limit` and optional filters: `kinds`, `scopes`, `tags`, `types`, `implicit` and `now`. Implicit queries exclude manual-activation documents. They collapse into the best-ranked candidate every later candidate with the same content hash or with chunk-hash overlap of 0.80 or more, and list the collapsed keys in its `aliases`. The engine also accepts `seen` (content hashes to drop) and `budget` (`total_bytes`, `per_kind_bytes`, `per_kind_candidates`), applied after ranking and before `limit`. No production caller sets either. Automatic memory recall instead rejects concepts already delivered at the same ID and revision, and budgets estimated tokens in the runner. Each `Candidate` reports `bytes`, the size of its title, description and body.

## Index storage and lifecycle

- The authoritative data is the OKF Markdown. Worktrees using the same canonical collection and model share a projection: searchable fields, document frequencies, lifecycle deadlines, links and exact path and symptom lookups. The lexical index lives under `<data>/recall/index/<sha256 of the collection root>/tantivy-v1`. A change in the analyzer revision invalidates its stamps.
- On a warm lookup the runner checks file and directory metadata, including replacement identity on Unix. It does not reparse unchanged Markdown or synchronize the index again. A change triggers reconciliation. Affected links can change the indexed document even if its body did not change. A tool batch searches one generation in event order. Time-based staleness applies without an edit. Only bounded candidate bodies are read for delivery. See `apps/core/src/resources/memory/recall.rs` and `events.rs`.
- Automatic memory recall records rejected stale, deprecated and superseded concepts, with their OKF trust, freshness and lifecycle, in the `session.recall.recorded` receipt.
- If the on-disk index cannot be opened, retrieval uses an in-memory index and leaves the directory untouched. If a write to an open index is busy or misses its deadline, that request uses an in-memory index. Any other write failure deletes the top-level files in the index directory and rebuilds it, and retrieval falls back to memory if the rebuild fails.
- A tag filter matches stored raw tags exactly. Exact tag matches compare normalized, case-folded tags.

## Embedding model provisioning

The semantic model is `BAAI/bge-small-en-v1.5`, with 384 dimensions, run as ONNX through FastEmbed with CLS pooling and a 512-token input limit. `provision::provision` downloads `model.onnx` (133,093,490 bytes), `tokenizer.json`, `config.json`, `special_tokens_map.json` and `tokenizer_config.json`. It fetches them from `Xenova/bge-small-en-v1.5` at revision `ea104dacec62c0de699686887e3f920caeb4f3e3` into `<data>/models/bge-small-en-v1.5/<revision>`. Each file's size and SHA-256 are verified, and a `.verified` marker is written. Loading re-verifies every pinned file and refuses unprovisioned or changed bytes. Downloads run only when the `memory` tool's `model-install` action is called with `authorized: true`. Until the model is provisioned and loaded, retrieval returns lexical results with `semantic: Unavailable`.

The runtime builds one `Semantic` instance for the process and passes it to repository memory and the skill resolver. It warms the model at startup when the pinned model is already provisioned. The dependency pins are `tantivy = "=0.27.0"` and `fastembed = "=7.8.0"` in the workspace `Cargo.toml`.

## Build requirement on macOS

The prebuilt ONNX Runtime static library calls `__isPlatformVersionAtLeast`, which the Rust toolchain does not link by default. `apps/core/build.rs` links `clang_rt.osx` from the resource directory of the `cc` compiler (`cc --print-resource-dir`) so release and test binaries link.

## Benchmark

`cargo bench -p ycoding-core --bench cue_recall -- --variant <name> --scratch <dir> [--models <dir>]` runs one variant. The `bm25`, `bge` and `hybrid` variants run against `apps/core/benches/cue-recall-labelled.json`, which holds 144 labelled queries: 72 development, 72 holdout and 20 negatives. The other variants are `precision` (the Markdown precision suite), `scale` (1000 documents) and `prefix` (prompt-prefix stability). `bge` and `hybrid` need `--models` pointing at a provisioned model directory.

Benchmark output marks its evidence as `synthetic_fixture`. Ranking summaries report Recall@5, Precision@1/3/5, MRR, nDCG@5, coverage, false positives on negative queries, and abstentions on positives. For the top-candidate activation proxy, coverage is the fraction of all queries returning any result, and precision is the fraction of nonempty results whose first hit is relevant. Accuracy also credits correct abstention on negative queries. Reports separate skill and concept queries, categories, and holdout from development; a rate without qualifying queries is `null`, not zero. The top-three candidate token proxy estimates text size from fixture bytes, including the portion labeled irrelevant. It does not run request assembly, apply budgets or measure injection. The `prefix` benchmark separately compares local wire encodings without contacting a provider; neither benchmark measures task completion, live relevance or billing.

The `auto` variant runs automatic memory recall over the labelled concept queries, once as written and once inside a prompt longer than 1,024 units, and reports found positives, false hits on negatives and latency. The `events` variant matches 20 synthetic tool errors and 20 near misses against symptom fields.

The `exchange` variant compares message and exchange units over the same synthetic messages and labeled evidence, with identical ranking and context limits. It does not index Session history or write to OKF.

`--variant delivery --split development` compares prompt-only retrieval and follow-ups at 768 tokens, then tests a separate 1,536-token allowance. It reads reference IDs from the serialized OpenAI Chat request without sending it. The versioned labels are in `apps/core/benches/recall/delivery-v1.json`. Keep scenario families together, freeze the candidate before `--split holdout`, and compare the same split and budgets with `--variant delivery-compare --old <path> --new <path>`. The larger budget is not evidence of better ranking.

The tables below are recorded measurements. Readers of this page have not re-run them. `auto` applies the default floors and `ranked` applies none.

| Variant                  | Mode   | Recall@5 | MRR  | nDCG@5 | Abstained negatives |
| ------------------------ | ------ | -------- | ---- | ------ | ------------------- |
| Custom BM25 scorer       | auto   | 0.75     | 0.72 | 0.72   | 4 of 20             |
| Tantivy BM25             | auto   | 0.74     | 0.74 | 0.74   | 19 of 20            |
| BGE only                 | auto   | 0.73     | 0.70 | 0.71   | 14 of 20            |
| BGE only                 | ranked | 0.90     | 0.84 | 0.85   | 0 of 20             |
| Hybrid (BM25 + BGE, RRF) | auto   | 0.82     | 0.81 | 0.81   | 14 of 20            |
| Hybrid (BM25 + BGE, RRF) | ranked | 0.94     | 0.89 | 0.90   | 0 of 20             |

In the recorded run, BM25 recalled none of the paraphrase queries with no lexical overlap. BGE alone and hybrid recalled 0.75 of them in `ranked` mode. The default cosine floor limited `auto` mode to 0.31 on that group, because paraphrase cosines clustered between 0.5 and 0.6.

Recorded cost on the same corpus (one process, Apple silicon, release profile; the custom BM25 scorer row comes from a separate run):

| Variant            | Cold first pass | Warm p50 | Warm p95   | CPU    | Peak RSS   | Index on disk | Notes                                                         |
| ------------------ | --------------- | -------- | ---------- | ------ | ---------- | ------------- | ------------------------------------------------------------- |
| Custom BM25 scorer | 130 ms          | 67.8 ms  | 444 ms     | 43.9 s | 47 MB      | 46 KB         | Includes a 4.5 s setup.                                       |
| Tantivy BM25       | 15 ms           | 0.09 ms  | 0.19 ms    | 0.17 s | 28 MB      | 91 KB         | Reopen sync 32 µs.                                            |
| Hybrid             | 164–172 ms      | 0.14 ms  | 3.5–3.6 ms | 5.1 s  | 427–429 MB | 88 KB         | 96 of 144 queries skip inference; query embedding p50 2.8 ms. |

The hybrid and BGE rows come from two hybrid runs and one BGE run against the pinned model installed through the `memory` tool's `model-install` action. In those runs, embedding the 88 documents took about 0.8 s and produced a 147 KB vector cache. A 1000-document corpus (8 MB of text) indexed in 0.44 s into 2.7 MB, answered queries in 2.4 ms at p50, and applied a single-document update in 84 ms. Latency varied with machine load, and repeated runs of the same variant differed by up to 7x.

## What this is not

The embedding model is a local ONNX model loaded offline, and it is never the conversational model. Only the `memory` tool's `model-install` action with `authorized: true` installs it.

- [Harness²](./harness.md) lessons are not searched by this engine. They are offered for a failed tool call or a file read or edit and matched exactly (`apps/core/src/resources/recall/event.rs`).
- The `/suggest` and `/prompt` helpers send at most three bounded search snippets per selected scope to their helper request only. They never inject anything into the Session or record it (`apps/core/src/session/helper_generation.rs`, `snippets`).
- Native Meeting document retrieval uses [explicit MCP bindings](./meeting-intelligence.md#mcp-knowledge-contract), not repository memory search. The scorer in `extensions/meeting/src/knowledge-memory.ts` belongs to the separate TypeScript extension, not the Rust analysis path.
- The web docs search scores public pages by title, section, description and body matches, not this engine (`apps/web/src/content/docs/search.ts`).
- The repository's `docs/okf` bundle is an OKF documentation bundle in the source tree, not a runtime memory collection or index.

Cue & Recall is YCoding's own engine in `apps/core`. It is unrelated to the GISX OKF engine, and no code or documentation in this repository references GISX.
