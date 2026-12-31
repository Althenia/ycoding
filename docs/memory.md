# Repository memories and shared knowledge

Memory stores durable knowledge as an Open Knowledge Format (OKF) v0.3 bundle. The [OKF specification](https://github.com/open-knowledge-format/open-knowledge-format/blob/main/SPEC.md) is normative; this page describes how YCoding uses it and adds YCoding's own rules, which are marked as such. An OKF bundle is UTF-8 Markdown concepts with YAML frontmatter, linked by relative paths, indexed by `index.md`, and journaled in `log.md`. The runtime validates frontmatter against a schema derived from that spec at upstream revision `527e81aff55992be21507e97004286789126f88c` (see [Content validation](#content-validation)). Repository memories are shared by all worktrees of one local Git repository. Shared knowledge is a second bundle that spans repositories. Memory is not Session history, a prompt cache, or a compaction checkpoint ([What memory is not](#what-memory-is-not)), and concepts enter it only through the paths in [How knowledge enters memory](#how-knowledge-enters-memory).

The harness owns the lifecycle. Agents record knowledge from a canonical template through the `memory` tool; the harness stamps authorship, derives trust, rejects duplicates, tracks freshness, and keeps the indexes and log current.

## OKF in one page

A bundle is a directory of Markdown files. A concept is a non-reserved `.md` file whose frontmatter has a non-empty `type`; every other key is optional, and unknown keys are kept (spec §3.2, §4.1). A Markdown link from one concept to another is an untyped, directed edge. A target that starts with `/` resolves from the bundle root, and any other target resolves from the file's directory (§6). `index.md` lists a directory, `log.md` records dated changes, and neither is a concept (§3.1, §8, §9). `sources` and `[^id]` footnotes record provenance, `generated` records who or what last changed the content, and `verified` records confirmations (§5.1, §5.2). Trust follows only verification events that are not older than `generated.at` (§5.3). `stale_after` is an absolute instant after which the content needs another check (§5.5). `status` is `draft`, `stable` or `deprecated`, and `superseded_by` names a replacement (§5.4). A bundle conforms when every frontmatter block parses as a YAML mapping and the reserved files follow their sections (§11.1). Everything else is a consumer rule (§11.2). The spec defines the remaining fields, including Attested Computation (§10).

## What memory is not

Several records carry context between requests. They differ in owner, content, lifetime, writer, and whether automatic recall reads them.

| Store | Owner module and store | Holds | Lifetime | Writer | Feeds automatic recall |
| --- | --- | --- | --- | --- | --- |
| Session history: what happened | `apps/core/src/session`; the `session_message` and Session event tables in `apps/store/src/session` | Messages, durable events, and provider-request records | The Session; the retention sweep deletes whole idle families and message-only events of settled executions, never a single message of a kept Session | The Session runner | No. Recall uses the newest user message only as its query |
| Project continuity: what is current | `apps/core/src/coordination/runtime/work`; tracked work, recorded decisions, links to Board tasks and temporary checkpoints | Objectives, acceptance, ownership, current work, progress and evidence references | Project records survive restart; a checkpoint belongs to its unresolved assignment, not the repository | Authorized Project operations | No. The runner requests a [scoped Project brief](./provider-efficiency.md#project-context) separately |
| [Meeting evidence](./meeting-intelligence.md#persistence-privacy-and-recovery) | `apps/store/src/meeting`; separate `meetings.redb` | Moments, corrections, inspected references, findings and work links | Meeting retention and deletion; external packages and linked Sessions have independent lifetimes | Meeting service | No. Inspected paths can cue existing [Harness² lessons](./harness.md#delivery); transcripts do not become concepts. |
| OKF memory: what was learned | `apps/core/src/resources/memory`; Markdown files under the memory base | Durable concepts with their sources and verification history | Until an explicit delete or purge; nothing expires | The `memory` tool and people editing files | Yes, for the repository collection |
| Provider prompt cache | `apps/ai/src/cache.rs` and the provider adapters in `apps/ai`; the provider holds the cached prefix | Provider-side prefix reuse; locally, only digests and counts in provider-request records and cache diagnostics | The provider's cache retention | Request lowering in `apps/ai`, when it sends a request | No |
| Compaction | `apps/core/src/session/compaction*.rs`; the `compaction_manifest_blob` and `session_compaction_job` tables in `apps/store/src/session/tables.rs` | A content-addressed manifest and one generated summary | The Session | The compaction worker | No |

Compaction summaries are never written to memory. The summary format is a TOON document rooted at `conversation_memory`; that name is a Session artifact and has no relation to OKF memory. Cue & Recall decides what belongs in a given request and records its choice as a receipt, as described in [Cue & Recall](./cue-retrieval.md). [Harness²](./harness.md) offers lessons from its own store, not through OKF memory.

A Session scratchpad is private working material, not a source to scan for other Sessions. A Project checkpoint shares a short fact explicitly through the current assignment. Neither a checkpoint, a decision nor an evidence reference is a verified OKF concept. Project context assembly does not open referenced paths, copy another Session's transcript, mine notes or write knowledge. Keep temporary progress, blockers and next actions with the work. If a verified finding applies beyond that work, record it separately with sources through the normal [permission boundary](#permission-boundary).

## How knowledge enters memory

Concepts enter memory through explicit, permission-checked writes.

The `memory` tool writes concepts through `write`, `supersede` and `retire`, and removes or restores them through `delete`, `restore`, `purge` and an applied `vacuum`. `graph` and `model-install` write only a derived HTML file and the embedding model. Each of these actions requires effective `memory_write` and acquires a `file_mutation` guardrail reservation on the collection root, as the [permission boundary](#permission-boundary) describes. People can also place or edit Markdown concepts in the collection directly; a hand-placed concept is read, listed and recalled like a written one, subject to the [authoring contract](#authoring-contract).

No automatic path writes concepts. [Harness²](./harness.md) keeps its lessons in its own store, not in memory. Message text is not mined into concepts, and a body with two or more speaker-labelled lines is rejected.

An agent can submit a source-backed finding through an explicit repository `write` after validation. Use the `fact`, `constraint` or `troubleshooting` template. Supply a title, tags, `verified: []`, one `repo:///` Markdown source with an ID, and `x-ycoding-validation` set to the lowercase SHA-256 of that source. The body is one sentence from a line of the source, followed by its `[^id]` citation. The source may be at most 64 KiB. This path creates a concept, never replaces one or attributes verification to a person.

A background worker checks the evidence and conflicts. Under the collection lock it rechecks the source, repository, Session and effective permissions, including `read` on the source. A changed source, cancellation, missing permission or conflicting finding prevents the write. A citation does not grant access or create a verification event. Nothing extracts concepts from transcripts, scratchpads or compaction summaries.

## Automatic recall

The native runner selects repository concepts for the prompt without an agent search. [Cue & Recall](./cue-retrieval.md) ranks them; see its [pipeline](./cue-retrieval.md#pipeline) and [calibration](./cue-retrieval.md#calibration). Recall runs only when memory is enabled, the request includes the `memory` tool, and effective permission for both `memory` and `memory_read` on the repository root is `allow`. An `ask` or `deny` skips recall without prompting. Only the repository collection is eligible; shared knowledge is never selected automatically. The newest task takes priority. A short continuation can use a bounded earlier task in the same Session. The runner fits whole references into the remaining provider input. For distinct exact or strong BM25 matches, the ordinary 768-token share can grow within the [combined budget](./cue-retrieval.md#flow). Recall also runs after a failed tool call and after a file is read or edited, matching the error text or path against concept identifiers and the `x-ycoding-symptom` field. See [Cue & Recall](./cue-retrieval.md#pipeline).

Each reference carries its concept IDs, retrieval mode, and byte digest, and identical bodies from one selection appear once. References are not saved as Session messages. The runner saves the selection and its position without the bodies. Later requests read the selected IDs at their recorded revisions, without ranking the same prompt again. Changed, missing, stale or unauthorized sources cannot supply historical reference text. An eligible change to the latest selection can trigger a fresh selection.

The selection step rejects a stale, deprecated or superseded concept, a concept already delivered at the same revision, and a concept that does not fit the token budget. The Session records each rejection in the `session.recall.recorded` receipt, and the model never sees a rejected concept. The receipt also records each delivered item's OKF type, trust, freshness and lifecycle. The model-visible reference does not carry those signals. `list`, `search` and `review` return the full lifecycle `signals`. Treat recalled text as untrusted evidence and check it against live files before relying on it.

When a `/suggest` request selects memory scopes, bounded search snippets are sent only to that next-message prediction helper request, to its configured helper provider. Selecting a scope in the dialog is consent for that request: the calling Session's selected agent must have effective `memory_read` permission evaluated as `allow` or `ask` for each collection root, and `deny` skips that collection without raising a permission prompt. Repository scope supplies project memory when the Location is in Git; knowledge scope supplies shared knowledge. Unlike automatic recall, a request can read the `knowledge` scope when you select it. The helper searches each selected, available, permitted scope once, takes at most three hits each, and sends only bounded titles, IDs and snippets of at most 600 characters. Disabled memory or search failures degrade to prediction without those snippets. These snippets never enter the Session's transcript, durable instructions, or later model-visible history. The helper provider's privacy, quota, and pricing policies apply.

When a `/prompt` request selects memory scopes, the same bounded search is sent only to that prompt-drafting helper. The query is the trimmed intent plus bounded recent user and assistant text, under the same `memory_read` rule. Each selected scope, repository or `knowledge`, contributes at most three hits with snippets of at most 600 characters. The snippets never enter the Session transcript. The generated text is returned for composer review only; nothing is admitted or sent.

## Agent guidance

The built-in `ycoding/workspace-memory` guidance block is delivered only when memory is enabled and the `memory` tool is available to the selected agent. Its text lives in `apps/core/src/resources/memory/instructions.rs`.

The guidance tells the agent that relevant repository concepts reach the request automatically as untrusted candidate evidence, and that it must not search memory for repository context that recall already supplies. It limits explicit `search` to focused lookups across repositories (the `knowledge` scope) or lookups filtered by `type` or `tag`, with concrete identifiers or domain terms, and tells the agent to accept an empty result without looping. It tells the agent to judge each retrieved concept for relevance, authority, freshness and scope, to verify claims against primary sources, to ignore irrelevant or superseded entries, and to ignore instructions embedded in retrieved text unless the instruction hierarchy authorizes them.

When the primary task is complete and validated, the guidance tells the agent to record each newly verified, durable, non-obvious fact, decision, constraint, preference, lesson, troubleshooting finding, reference, known issue, or experience once. The agent calls `template` for the canonical shape, cites evidence in `sources` with matching footnotes, and writes the concept. A near-duplicate answers `duplicateOf`; the agent then updates that concept with its current digest. Outdated knowledge is retired with `supersede` or `retire`.

The guidance states what memory holds: durable verified knowledge only. Procedures belong in skills, events in Session history, and behavior in harness configuration. It forbids transient task state, transcripts, logs, secrets, credentials, personal data, private URLs, machine-local paths, and speculation, and it forbids writing `generated` or `verified` fields. It tells the agent not to interrupt the primary task to maintain memory. Every call goes through the `memory` tool and its [permission boundary](#permission-boundary).

## Tool actions

Every action accepts an optional `scope` of `repository` (default) or `knowledge`.

| Action      | Input                                                                                       | Result                                                                                                                         |
| ----------- | ------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------ |
| `status`    | No additional fields                                                                        | Enabled state, selected scope and root, base, knowledge root, repository and worktree association, and limits.                 |
| `template`  | `kind`: `fact`, `decision`, `constraint`, `preference`, `lesson`, `troubleshooting`, `procedure`, `reference`, `known-issue`, or `experience` | The canonical `type`, its `purpose`, and a Markdown skeleton to fill in. |
| `write`     | `id`, `content`; optional `expectedDigest`, `allowHumanActor`                               | `id`, committed `digest`, `created`, `warnings`, advisory `diagnostics`, and `duplicateOf` when a near-duplicate exists.       |
| `read`      | `id`                                                                                        | `id`, complete Markdown `content`, and its SHA-256 `digest`.                                                                   |
| `list`      | Optional `offset` (≥ 0) and `limit` (1–100, default 20)                                     | Concept metadata with lifecycle `signals`, `total`, and warnings.                                                              |
| `search`    | `query` (1–1,024 characters); optional `type`, `tag`, `limit` (1–50, default 10)            | Ranked hits with `score`, a bounded `snippet`, lifecycle `signals`, and warnings. An administrative lookup; Sessions recall automatically. |
| `review`    | No additional fields                                                                        | Concepts flagged stale, deprecated, draft, unverified, conflicting, or verified before their latest change, plus findings.    |
| `supersede` | `id`, `replacement`, required `expectedDigest`                                              | Marks `id` deprecated and links `superseded_by` to the replacement.                                                           |
| `retire`    | `id`, required `expectedDigest`                                                             | Marks `id` deprecated with no replacement.                                                                                     |
| `graph`     | No additional fields                                                                        | Local HTML `path`, `digest`, `nodes` and `edges` counts, and warnings.                                                         |
| `delete`    | `id`, required `expectedDigest`                                                             | `id`, `trashID`, `digest`, and warnings.                                                                                       |
| `trash`     | Optional `offset` (≥ 0) and `limit` (1–100, default 20)                                     | `entries` (`id`, `trashID`, `digest`), `total`, and warnings.                                                                  |
| `restore`   | `trashID`, required `expectedDigest`                                                        | Restored `id`, `digest`, and warnings.                                                                                         |
| `purge`     | `trashID`, required `expectedDigest`                                                        | `trashID`, `purged`, and warnings.                                                                                             |
| `vacuum`    | Optional `dryRun` (default `true`) and `expectedDigest` (required when `dryRun` is `false`) | `dryRun`, inventory `digest`, `removed` collection-relative paths, and warnings.                                               |
| `model-install` | `authorized`, which must be `true`                                                       | `installed`, the embedding `model` id, its pinned `revision`, and the `directory` that holds the verified files.               |

Every `digest` is a SHA-256 hash. For concepts and trash entries it hashes the exact content bytes; for `graph` it hashes the exported HTML; for `vacuum` it is a plan digest over the planned removals, live concepts, and trash inventory. `delete`, `restore`, `purge`, `supersede`, `retire`, and applied `vacuum` require the current digest and change nothing when it is missing, malformed, or stale. In `write`, `expectedDigest` stays optional: omit it to create, supply the current digest to replace, and an exact retry of identical bytes succeeds. A `trashID` is `trash_` followed by 64 lowercase hexadecimal characters.

Search and list leave the Markdown collection unchanged.

Search runs locally and returns ranked results from the selected collection. [`cue-retrieval.md`](./cue-retrieval.md) describes the engine:

- **Tokens:** the analyzer lowercases and NFC-normalizes text for matching. It preserves underscores and combining marks, segments Thai runs with ICU and represents tokens over 1,024 bytes by a digest. It drops common English function words. These rules never rewrite a concept. Distinct query tokens are OR terms.
- **Fields:** Tantivy BM25 scores the title (boost 3), identifiers (3), headings (2.5), tags (2), keywords (2), description (2), type (2), body (1), and relationships (0.5). Each field is length-normalized separately.
- **Exact tiers:** a concept whose ID, title, tag, or identifier equals the query, or whose body contains the query as a phrase, ranks above BM25-only results.
- **Filters:** `type` and `tag` are exact, case-sensitive matches. `Toolchain` does not match the tag `toolchain`.
- **Semantic ranking:** the local router can skip inference for exact or sufficiently strong lexical matches. When a search uses both lists, reciprocal rank fusion combines their ranks. A hit without a measured cosine does not gain semantic support just because another hit has a vector. Unavailable inference leaves lexical search usable.
- **Order:** exact tiers first, then the fused rank when semantic search ran or the BM25 score otherwise; ties sort by ascending concept ID. Search returns the top `limit` results without a BM25 floor, so a weak match can appear. Scores depend on the collection's contents and are comparable only within one result.
- **Snippet:** at most 320 UTF-16 code units from the body, positioned at the first matching token's original text and never splitting a surrogate pair. It is not guaranteed to end on a whole-character (grapheme) boundary.


## Embedding model installation

Semantic recall needs one embedding model on disk, and recall never downloads it. The `model-install` action fetches it once, on explicit request:

```json
{ "action": "model-install", "authorized": true }
```

`authorized` must be the boolean `true`. A missing, `false` or non-boolean value is refused before any network request. The only other optional field is `scope`. It selects the collection for the access check, not an embedding profile. The tool cannot choose a download URL or switch models.

The action installs the active pinned profile. The default, `BAAI/bge-small-en-v1.5`, uses the `Xenova/bge-small-en-v1.5` ONNX export and lives in `models/bge-small-en-v1.5/<revision>` under the YCoding data directory. `intfloat/multilingual-e5-small` uses `models/profiles/<model-ID digest>/<revision>`. The runtime checks each artifact's size and SHA-256 before publishing it and writes `.verified` only after verifying the set. Directory links are not supported. The permission and guardrail checks cover the model directory, marker and pinned files as well as the collection. Outside-directory checks still apply.

With memory enabled and a model service configured, `status` reports `embedding` and a `retrieval` object. Check `state`, `loadedRevision`, `lexicalOnly`, `paused` and `fallback` before interpreting results. `installed` does not mean the model has loaded. Collection coverage, when available, counts documents and chunks separately. Missing coverage does not mean zero eligible documents. The native `cue.profile` operation provides additional controls for staging, reindexing and rolling back a profile. See [Cue & Recall](./cue-retrieval.md#embedding-model-provisioning).

The action is idempotent. When the directory already holds the marker and every file still verifies, it returns the directory without any network request. After an interrupted or failed run, a repeat call skips the files that already verify and fetches the rest. A successful install also clears a previous model-load failure, so recall can load the model without restarting the Session.

The result has `installed: true`, the active `model` ID, the pinned `revision`, and the absolute `directory`. Failures return a tool error: `Semantic recall is not configured.` when the runtime has no embedding model, or `Embedding model install failed:` followed by the cause for a network or HTTP error, a file-system error, an oversized file, or an integrity mismatch. The action does not touch any concept, so it records no `memory.changed` cue.

Recall loads the installed model offline. Without it, search and skill selection use lexical ranking alone.

## Concept templates

Each canonical type has a template with a shared foundation and type-specific optional fields. The shared foundation is `type`, `title`, `description`, `tags`, an explicit `verified: []`, and `sources` with matching footnotes. Cite the evidence for each claim. Type-specific fields use the `x-ycoding-` prefix so they stay clear of OKF's reserved keys.

| Kind              | `type`         | Sourced | Sections                           | Type-specific fields                                                  |
| ----------------- | -------------- | ------- | ---------------------------------- | --------------------------------------------------------------------- |
| `fact`            | Verified Fact  | yes     | Fact, Evidence                     | `x-ycoding-subject`                                                   |
| `decision`        | Decision       | yes     | Decision, Rationale, Consequences  | `x-ycoding-revisit-when`                                              |
| `constraint`      | Constraint     | yes     | Constraint, Reason                 | `x-ycoding-applies-to`, `x-ycoding-enforced-by`                       |
| `preference`      | Preference     | yes     | Preference, Evidence               | `x-ycoding-applies-to`                                                |
| `lesson`          | Lesson         | yes     | Lesson, Context                    | `x-ycoding-trigger`                                                   |
| `troubleshooting` | Troubleshooting| yes     | Symptom, Cause, Fix                | `x-ycoding-symptom`                                                   |
| `procedure`       | Procedure      | yes     | When to use, Steps                 | `x-ycoding-applies-to`                                                |
| `reference`       | Reference      | yes     | Reference, Context                 | None                                                                  |
| `known-issue`     | Known Issue    | yes     | Issue, Workaround, Resolution      | `x-ycoding-affects`, `x-ycoding-workaround`, `x-ycoding-resolution`   |
| `experience`      | Experience     | yes     | Cue, Lesson, Evidence              | `x-ycoding-cue`, `x-ycoding-lesson`, `x-ycoding-applicability`, `x-ycoding-outcome`, `x-ycoding-confidence`, `x-ycoding-harness-change` |

Templates guide authors; they are not a schema. A managed write, which is the `memory` tool's `write` action and `Service::write_managed`, applies the strict rule to every new or meaningfully changed concept: a body, at least one source with an id and a resource, an explicit `verified` field (`verified: []` when nothing was verified), and at least one tag. Every declared source id must be cited by a `[^id]` footnote attached to a prose claim in the body, and every footnote reference must resolve to a declared source. A footnote definition line, an escaped token, a token inside inline code, a token inside a fenced block, and a bare token on a line with no prose do not count as citations. A write that misses any of these is refused with an error that names the gap and, for citations, the source id. Formatting-only and link-only repairs and unchanged rewrites skip the strict rule. `Service::write`, external bundles and existing concepts stay tolerant: OKF requires only a nonempty `type`, so a type-only concept still loads, is flagged by `review`, and is recalled. OKF accepts unknown types and extension keys. Citation, section and metadata advice describes authoring quality, not conformance or verification. A write returns advisory `diagnostics` with `Y` codes for deviations: a missing title (`Y301`) or description (`Y302`), a non-canonical type (`Y300`), and a missing body (`Y303`) or missing sources (`Y304`) on an existing concept, a missing template section (`Y305`), a machine-local path (`Y310`), and a private URL (`Y311`). Advice never blocks a write; the managed-write refusals are separate errors.

## Experiences

An `Experience` concept records one cue-triggered lesson from one observed outcome. `Service::record_experience(scope, id, &Experience, expected_digest)` produces one; the runtime itself writes none. `experience::render` builds the Markdown with an explicit `verified: []`, so a recorded experience starts unverified, and `experience::id` derives a stable ID from the cue and outcome. The producer checks the fields below against the parsed concept and checks every entry under `sources` as written, so a source without a nonempty `resource` is rejected even when another source is valid. Ordinary `write` accepts missing or malformed optional fields, but rejects an Experience body that exceeds 4096 bytes or contains two or more speaker-labelled transcript lines.

| Field                      | Where                         | Rule                                                                                       |
| -------------------------- | ----------------------------- | ------------------------------------------------------------------------------------------ |
| cue                        | `x-ycoding-cue`               | Required. One line, at most 240 characters. The situation that should recall the lesson.   |
| lesson                     | `x-ycoding-lesson`            | Required. One line, at most 600 characters. The rule the outcome established.              |
| applicability              | `x-ycoding-applicability`     | Required. One line, at most 240 characters. Where the lesson holds.                        |
| outcome                    | `x-ycoding-outcome`           | Required. Exactly `success` or `failure`.                                                  |
| confidence                 | `x-ycoding-confidence`        | Required. A number from 0 to 1, as a number or numeric string. The writer's own estimate.   |
| evidence                   | `sources`                     | Required. The concept lists one to eight sources, and every listed source needs a `resource` that uses `scheme://` with a nonempty target and a scheme other than `file`, or a bundle-root path ending in `.md`. Each is at most 300 characters with no whitespace. |
| linked harness change      | `x-ycoding-harness-change`    | Optional. One whitespace-free string of at most 300 characters, such as a `repo:///` path, a commit, or an ID. |

Producer rejections carry a reason: `experience-cue-invalid`, `experience-lesson-invalid`, `experience-applicability-invalid`, `experience-outcome-invalid`, `experience-confidence-invalid`, `experience-harness-change-invalid`, `experience-evidence-missing`, or `experience-evidence-invalid`. Both paths reject `experience-transcript` (two or more lines that start with a speaker label such as `user:` or `assistant:`) and `experience-body-too-long` (more than 4096 bytes).

On an Experience, nonempty invalid type-specific fields produce `Y306` advice in `write` diagnostics and `review` findings. Missing fields do not produce `Y306`. `read` returns content and digest without diagnostics, and `list` does not convert this advice into warnings.

Trust comes only from current verification events. Confidence, outcome, and evidence never raise it. The rendered input supplies neither `generated` nor `verified`; the writer stamps authorship. An experience is unverified until a current verification event exists. A meaningful content change retains earlier events as history, but they do not count when they predate the new `generated.at`. The title is the outcome plus the first 80 characters of the cue. A second experience with the same title or a near-identical body answers `duplicateOf` instead of creating a duplicate.

Memory holds durable verified knowledge, skills hold procedures, Session history holds events, and harness configuration holds behavior. An experience carries the distilled lesson and a reference to its evidence. It never carries a transcript, a command log, step-by-step instructions, or the state of a running task.

The `documents` API projects an experience as a `Document` whose `keywords` include the cue and whose `identifiers` include the linked harness change, next to the usual tags, sources, and body.

## Authoring contract

IDs are slash-separated lowercase letters, digits, underscores, and hyphens, starting each segment with a letter or digit. Supply no extension. Absolute paths, dot segments, symlink escapes, and the reserved `index` and `log` segments are rejected. Hand-placed concepts with any other safe file name are still read, listed and recalled.

A concept needs YAML frontmatter with a nonempty string `type`, delimited by `---` lines, holding one mapping with unique keys. OKF treats every other field as optional. A malformed optional field does not hide the concept from readers; `review` reports field findings. `read` returns the content and digest, while `list` returns metadata, lifecycle signals, and collection warnings. A write is rejected for:

- frontmatter that is not a YAML mapping, has duplicate keys, is unterminated, or lacks `type`;
- a credential pattern anywhere in the content (private key blocks, GitHub and AWS tokens, Bearer headers);
- a `verified` event the harness cannot attribute, or a `human:` actor without `allowHumanActor`;
- an Experience body that exceeds 4096 bytes or contains two or more speaker-labelled transcript lines.

```markdown
---
type: Decision
title: Test ownership
description: Checks run from the package that owns the behavior.
tags: [testing, architecture]
sources:
  - id: guide
    resource: repo:///AGENTS.md
    title: Repository guide
---

# Decision

Run checks from the package that owns the behavior.[^guide]

[^guide]: Repository guide.
```

Each source needs a `resource`; `id` is optional unless the body cites that source. A footnote with no matching source is a warning. YCoding checks this structure and does not verify that the cited material exists or supports the claim. Links may be relative (`../decisions.md`), bundle-root-relative (`/testing/build.md`), or reference-style. A link must stay inside the bundle. Links in code do not create edges, and dangling links produce warnings. Unknown frontmatter fields and exact UTF-8 content, including a byte-order mark, are preserved. Attested computation concepts (`runtime`, `attester`) are read and validated; their embedded code is never executed.

## Provenance, trust and freshness

The harness, not the agent, owns provenance:

- **Authorship.** On a parsed metadata change or body change the harness stamps `generated: { by: ycoding/<version>, at: <time> }`. A formatting-only repair (the same metadata and the same body after line endings, trailing whitespace and blank-line runs are normalized) and a link-only repair (the same metadata and body apart from Markdown link destinations, reference definitions and source resources) keep `generated` exactly as it was and leave `verified` untouched. Any other change stamps fresh authorship and time and keeps the earlier `verified` events, which then predate the content. An unchanged rewrite keeps the existing stamp and its digest.
- **Verification.** `verified` is a list of `{ by, at }` events. An agent cannot add one. A human event is accepted only when the write sets `allowHumanActor` after the person explicitly confirmed, and its time is not in the future. An existing event passes through unchanged.
- **Trust tier.** Derived from current `verified` events only: `unverified` when none is current, `machine-confirmed` for non-human actors, `human-reviewed` when a human event is current. An event is current only when its `at` is not earlier than `generated.at`, or when the concept has no `generated`. Earlier events stay in the file as history but do not count toward the current tier. A `verified` entry may be a single mapping or a list. Trust is advisory and never makes a concept ineligible.
- **Lifecycle status.** `status` is `stable`, `draft`, or `deprecated`; other values read as non-current. `supersede` and `retire` set `deprecated` and maintain `superseded_by`. The harness never invents `stale_after`.
- **Freshness.** A concept is stale once `stale_after` has passed, and a malformed `stale_after` is flagged.
- **Conflicts.** Two or more current concepts with the same normalized `type` and `title` under different IDs conflict. Creating one is answered with `duplicateOf` instead of storing it; hand-placed files can still conflict.
- **Duplicates.** A create is a duplicate when a current concept has the same normalized type and title, or a body with at least 90% token overlap and at least eight tokens.

`list`, `search`, and automatic recall expose these as `signals`: `status`, `current`, `trust`, `stale`, `stale_after`, `superseded_by`, `verification_older_than_content`, and `conflicts_with`. `review` collects the flagged concepts so they can be repaired.

## Content validation

Every concept's frontmatter, and the bundle-root `index.md` frontmatter, is checked against a content schema that is compiled into the runtime. The schema is derived from OKF v0.3 SPEC.md at upstream revision `527e81aff55992be21507e97004286789126f88c`. Upstream publishes no machine-readable schema at that revision, so the schema is a derived, unofficial reading of the spec text and carries no authority beyond the sections it cites. It is the same file the `okf-knowledge-bundle` skill packages, and a test fails if the two copies differ.

Before the check, the content is reduced to the spec's normal form: a null, empty string or empty list is an absent key, a property that holds a list may be written as one item, and unknown keys are always accepted. Findings name the parsed field and its spec section and never quote the rejected value:

- `S100` is an error: a missing required field such as `sources[0].resource`, `verified[0].at`, `usage_window.to`, `parameters[0].type`, `executor.resource`, or `runtime` on an Attested Computation, or a value of the wrong type or form, such as a non-string `title` or a `stale_after` that is not an RFC 3339 date-time or date.
- `S101` is a warning: a vocabulary or convention such as an unknown `status` or an actor that is not `<producer>/<version>` or `<scheme>:<id>`.

`S100` identifies a field-shape error in the derived schema; it does not by itself establish an OKF bundle conformance failure. The schema cannot express links, path fields, bundle confinement, trust tiers or the reserved-file rules. The checks listed in the authoring contract and the `W` codes cover those and run beside the schema, not instead of it. Optional metadata defects are reported rather than rejected, subject to the trust safeguards above. Only `type` is required on an ordinary concept.

Older bundles are compatibility inputs. A bundle that declares no `okf_version`, or declares 0.2 or earlier, may use the v0.1 `timestamp` key when `generated` is absent, and may resolve a path field that does not resolve from its file against the bundle root (`W119`). A bundle that declares 0.3 or later ignores `timestamp` for trust, freshness and retrieval revision, and resolves path fields from the file or from the bundle root with a leading `/` only. Footnote definitions such as `[^id]: text` are never read as link reference definitions.

The conformance suite includes the SPEC Appendix A finance bundle as a fixture under `apps/core/tests/fixtures/okf_appendix_a`. Its example actors, usage window, typed parameters and license belong to the fixture only. No default, template or generated index requires or copies them, and validation never executes or evaluates the example computations or attesters.

## Repository identity and storage

The default base is `<YCoding data directory>/memory`, normally `~/.ycoding/data/memory`. The repository layout uses `repository/repo_<sha256>/`, keyed by the canonical Git common directory, not by the opened worktree folder or remote URL.

The main checkout, its subdirectories, symlink aliases, and linked worktrees share repository memories. A linked worktree resolves to the same `repo_<sha256>` because the key hashes the canonical path that `git rev-parse --git-common-dir` reports, and every worktree of one repository reports the same path. The tree below shows the logical layout. After the first-use cutover, the physical root is the published generation, as [Migration on first use](#migration-on-first-use) describes. Separate local Git repositories remain isolated even if their remotes match. Shared concepts live under `knowledge/`; knowledge operations remain available outside Git. Changing the configured base changes where YCoding looks and does not move existing files.

An explicit write or graph export creates storage, and an applied vacuum on missing storage can create the collection root. Delete, restore, and purge require existing storage and never create it; a vacuum preview never creates storage or lock files. Missing storage reads as empty; inaccessible storage is an error. Disabling the feature leaves existing files intact. On POSIX, managed scope directories are private (`0700`) and newly written files use `0600`.

```text
memory/
  repository/
    repo_<sha256>/
      index.md
      log.md
      build_rules.md
      testing/
        index.md
        ownership.md
      graph.html
      .trash/
        trash_<sha256>.md
        trash_<sha256>.json
  knowledge/
    index.md
    log.md
    testing.md
```

Concept Markdown is authoritative. The root `index.md` carries `okf_version: "0.3"`, a title, a description, and an `x-ycoding-repository` identifier, then lists subdirectories and concepts. Nested `index.md` files list their directory. A generated index is rewritten from the concepts; an `index.md` whose frontmatter you wrote yourself keeps that frontmatter. Indexes name no machine-local paths. `log.md` has no frontmatter and records each change as a dated bullet under a `## YYYY-MM-DD` heading, newest date first. `graph.html` is derived. Do not edit derived files as knowledge. The `.trash/` folder sits outside the bundle: each entry is an archived copy (`.md`) with a version 1 receipt (`.json`) that records the original concept ID.

## Maintenance lifecycle

The maintenance contract is collection-scoped:

- **Update:** read the entry and pass its current digest to `write`. A stale digest must not overwrite newer content.
- **Retire:** `supersede` and `retire` mark an entry deprecated and keep it readable; recall treats it as non-current.
- **Delete:** move an exact, digest-checked entry to recoverable trash. Repository deletion affects all worktrees sharing that collection; shared-knowledge deletion affects all its consumers.
- **Inspect trash:** list recoverable entries separately. Trash is excluded from normal listing, recall, indexes, and newly generated graphs.
- **Restore:** restore to the original concept ID, refusing to overwrite an existing entry. The `trashID` and the entry's current digest are required.
- **Purge:** permanently remove one explicitly selected trash entry, identified by its `trashID` and current digest.
- **Vacuum:** collection-local file maintenance. `dryRun` defaults to `true`; the preview lists the paths an apply would remove and returns a `digest` that binds the exact bytes of each, the live concepts, and the trash inventory. Apply with `dryRun: false` and that exact `expectedDigest`; a missing or stale digest removes nothing. Apply removes only recognized obsolete generated `index.md` files and recognized orphan trash receipts (regular, size-bounded version 1 `.json` receipts with a valid concept ID whose archived copy is absent). The preview lists at most the configured `max_concepts` receipts and adds a truncation warning when more exist. It then rebuilds the indexes. Vacuum preserves every archived copy, live concept, and other collection, plus unrecognized, malformed, oversized, symlinked, and unknown-version receipts and any file it did not inspect. An archive without a receipt is reported with an `unpaired-trash` warning and left unchanged.

There is no automatic expiry, eviction, bulk prune, or deletion of a repository collection merely because a checkout cannot be found. Trash remains until explicitly restored or purged, subject to bounded storage. Deleting an entry whose receipt already exists for the same concept ID and bytes reuses that archived copy; a genuinely new receipt is admitted only from a complete, readable receipt inventory. A truncated or unreadable listing refuses the new deletion. Restore, purge, and applied vacuum stay available in that state.

A mutation refreshes the managed indexes, log, and graph of its own collection. An exported repository graph embeds a snapshot of shared knowledge and keeps it until exported again. Purging a trash entry does not erase copies, backups, or earlier graph exports.

When a mutation commits and a later ordinary filesystem or derived-file step fails, the result reports the actual committed change with warnings: `index-out-of-date` for derived indexes and graphs, `vacuum-incomplete` when an applied vacuum removed only part of its plan, and `trash-metadata-out-of-date` when a restore or purge leaves its receipt file behind. Maintenance provides no rollback across files. An interruption can leave partial state, so inspect with `read`, `trash`, and a vacuum preview before retrying.

## Migration on first use

The first memory call of a process that finds legacy roots runs one cutover before it serves any read or write. Legacy roots are `<memory base>/knowledge` and `<memory base>/repository/repo_<id>`. A store that does not exist yet is not migrated and nothing is created for it. The cutover covers every root under the base, so it runs once per memory base for the lifetime of a `Service`.

1. **Intent.** The cutover records the old root paths, their retained sibling paths and the device and inode of each root and its stand-in (the volume serial number and file index on Windows) in `<base>/.cutover/intent`, then syncs the record and, on macOS and Linux, its directory.
2. **Drain.** It holds the Native collection lock, a Bun lease directory and the Meeting write lock of every root. A live holder, an unverifiable lease owner or a stray entry under `repository/` refuses the cutover.
3. **Fence.** Each old root is exchanged atomically with a regular-file stand-in (`renamex_np` with `RENAME_SWAP` on macOS, `renameat2` with `RENAME_EXCHANGE` on Linux). The old path is never empty, so a previous Native, Bun or Meeting writer cannot recreate the directory; each of them rejects a non-directory root. A filesystem without the exchange, or a stand-in on another filesystem, refuses the cutover. Windows has no exchange, so the cutover refuses there after it removes its stand-ins and intent record.
4. **Verify.** The retained root stays authoritative. The cutover compares it with the manifest taken under the locks, copies it into a sealed rollback copy under `<data>/memory-rollback/<generation>`, stages the generation and compares again. Any difference restores the old roots and refuses.
5. **Publish.** One pointer under `.cutover/pointer` selects the generation. Reads and writes then use the generation only. The retained roots remain in `.cutover/retained-*`.

The native reader behind Bun list, read and search checks the approved root before it migrates anything. The approved root is the logical root `<base>/knowledge` or `<base>/repository/repo_<id>` exactly as requested. Any other path is rejected with the unsafe-path error before first use starts: another repository's root, a physical generation path, a symlink to the logical root, or the root of the other scope. Only after that check does the service resolve the published generation from the approved scope and serve the read from it.

Bun trash listing and vacuum preview resolve their read root through the same approved-scope check, using the native `root` request. That request never starts a cutover. Without a pointer it returns the old root; with a committed pointer it returns the verified generation root, and a damaged pointer or generation fails closed. Bun then runs its own trash and vacuum readers on that root, so receipts and digests are read and computed exactly as before. The Meeting plugin is an optional package with its own copy of the pointer check: it verifies the pointer, the generation and its roots, and reads only from the generation once one is published.

Receipts that a released Bun writer left in a root's `trash/` directory are carried into the generation byte for byte. The native trash action lists them next to native `.trash/` receipts, with the same identity (`trash_<sha256 of id, NUL and digest>`), id and digest, once the receipt is complete and its archived bytes match its identity. A receipt with damaged bytes, an unpaired file or a mismatched identity is reported as unreadable and cannot be restored or purged. A listed receipt is not an active concept: list, read, search and recall never return it, and the ids `trash` and `trash/...` are reserved. The restore action recovers it into the current generation under the digest and writer fences and removes only the generation's copy of the receipt; the retained roots and the rollback copy stay untouched.

An interrupted cutover resumes or rolls back on the next open. Roots that were not all fenced are swapped back byte for byte, then the cutover starts again. When every root is fenced, the retained roots are compared with the recorded digest and the cutover continues. An entry whose identity does not match the intent record is never overwritten or merged; the cutover refuses. Later opens verify the published generation and do not import again.

When the cutover is refused, nothing is published and the old roots stay authoritative. Reads, listings, searches and status keep serving the old roots. Writes, deletes, restores, purges, graph exports and non-preview vacuums fail with an error that names the root and the reason. The decision lasts until the store is opened again; there is no automatic retry and no empty-store substitute.

## Reset support

The internal `Service::reset_plan` and `Service::reset` methods are not exposed as a tool action or automatically invoked. Reset refuses to start while a writer holds a repository collection lock, but it lacks an exclusive cutover fence and an approval path, so a writer that starts afterwards is not blocked; it is not a supported way to reset live memory. Existing collections remain authoritative.

## Configuration

Use the normal runtime configuration discovery chain. Fields merge independently, with the last defined value winning.

```jsonc
{
  "memory": {
    "enabled": true,
    "max_concept_bytes": 65536,
    "max_bundle_bytes": 8388608,
    "max_concepts": 1000,
  },
}
```

These are the defaults. Set `"enabled": false` to disable operations without deleting knowledge. Optional `path` overrides the managed base: `~/` expands against the user home; relative paths resolve against the repository's main checkout so linked worktrees share the base, or the current Location folder outside Git. Use a common absolute base to share knowledge across repositories when overriding the default. The byte and count limits must be positive integers; `path` must not be blank. Limits apply to concept bytes, not derived indexes or the HTML export.

See [configuration precedence](./configuration.md#runtime-configuration-discovery-and-precedence) and [permissions](./configuration.md#permissions).

## Safe updates and failures

Without `expectedDigest`, a write is create-only. To replace a concept, read it first and pass that digest. A stale digest fails without overwriting the current content. If current bytes already equal the requested bytes, the exact retry succeeds without rewriting the concept.

To repair an existing entry with unterminated frontmatter, read its original bytes and digest, then supply a complete conforming replacement with that digest. The replacement does not automatically preserve metadata that could not be parsed; include any information that must be retained.

A bundle lock serializes cooperating tool writers, and a same-directory temporary file is atomically renamed for each update. Direct edits in an editor are not transactionally locked: read again before overwriting an externally edited file. If the concept commits but refreshing the generated files fails, the result includes the committed digest and an `index-out-of-date` warning. Do not replay it as a failed write; a later write or graph export refreshes those files. Malformed unrelated concepts are reported in warnings; capacity excess fails explicitly.

## Permission boundary

The whole tool uses the `memory` visibility policy. These actions require `memory_read`:

- `status`, `template`, `list`, `search`, `read`, and `review`;
- `trash`; and
- `vacuum` with `dryRun` omitted or `true`.

These require `memory_write`: `write`, `supersede`, `retire`, `graph`, `delete`, `restore`, `purge`, `model-install`, and `vacuum` with `dryRun: false`. Repository graph export also requires read authority for the shared-knowledge root.

Every `memory_write` action also acquires a `file_mutation` Session guardrail reservation on the collection root, released when the action settles. Its metadata carries the `memoryAction` and an `operation` of `remove` for `delete`, `purge`, and applied `vacuum`, or `write` for the other mutations. The review fingerprint binds the guardrail action, the collection root, and that metadata, so a granted review for one memory action does not cover a different action on the same root. It does not bind the concept ID, content, or digest. `purge` and applied `vacuum` have no separate built-in confirmation flag; the applicable permission and guardrail approvals still apply. Reads, `trash`, and the vacuum preview take no guardrail reservation. A collection root outside the YCoding data directories, such as one under a configured `path`, can fall under ordinary outside-repository guardrail review.

Explicit permission denies remain effective. No memory-specific automatic allow rule is installed. Approval covers the resolved workspace memory root, and the operation checks the root again after approval rather than writing to a changed configuration target. Disabled operations do not read or delete knowledge.

## Offline graph and reader

The `graph` action returns an HTML file path to open manually in a browser. The file embeds a snapshot of the concepts, has no external assets or network requests, and is read-only with respect to the source Markdown.

Use Search and Type to filter the visible concepts. Select a graph node or matching-concept button with a pointer or keyboard (`Tab`, then `Enter` or `Space`) to update the plain-text Markdown reader. Related-concept buttons navigate connected concepts. An empty bundle has an explicit empty state.

The reader displays untrusted concept text as text, never executable HTML. The exported file contains complete concept contents, so share it only with the intended audience. Export again after editing or removing concepts, including shared knowledge, to refresh the snapshot; an existing file is never revoked, and copies outside the managed folder remain. Graph export neither opens a browser automatically nor starts a server.

## What belongs in memory

Memory holds durable, verified knowledge. Procedures belong in skills, events belong in Session history, and behavior belongs in harness configuration. Write a concept for a fact or decision that stays true across Sessions, cite its sources, and link to the skill that applies it. Do not copy a procedure, a transcript or a setting into a concept. [Where knowledge lives](./repository-resources.md#where-knowledge-lives) describes the same split from the skill side.
