---
type: Architecture
title: Repository Memory and OKF
description: YCoding memory stores durable knowledge as OKF v0.3 Markdown concepts
  per repository and in a shared knowledge bundle, written only through explicit authorized
  actions and recalled automatically from the repository scope alone.
tags:
- memory
- okf-v0-3
- repository-memory
- shared-knowledge
- explicit-writes
generated:
  by: agent:ycoding
  at: '2026-12-30T20:19:52+00:00'
verified: []
sources:
- id: memory-doc
  resource: repo:///docs/memory.md
- id: arch-doc
  resource: repo:///docs/architecture.md
- id: okf-spec
  resource: https://github.com/open-knowledge-format/open-knowledge-format/blob/main/SPEC.md
  title: Open Knowledge Format specification
- id: tool
  resource: repo:///apps/core/src/tools/builtin/memory.rs
- id: recall
  resource: repo:///apps/core/src/session/recall.rs
- id: experience
  resource: repo:///apps/core/src/resources/memory/experience.rs
- id: worktree
  resource: repo:///apps/core/src/platform/worktree/mod.rs
---

## OKF in YCoding

YCoding memory stores durable knowledge as an Open Knowledge Format v0.3 bundle of UTF-8 Markdown concepts with YAML frontmatter, linked by relative paths, indexed by `index.md` and journaled in `log.md`.[^memory-doc]
The OKF specification is normative, and the YCoding memory page describes how YCoding uses it and marks the rules that YCoding adds.[^memory-doc][^okf-spec]
A concept is a non-reserved `.md` file whose frontmatter has a non-empty `type`, and `index.md` and `log.md` are never concepts.[^okf-spec]
OKF records provenance with `sources` and `[^id]` footnotes, records the last meaningful change in `generated`, records confirmations in `verified`, and computes trust only from verification events that are not older than `generated.at`.[^okf-spec]
OKF expresses lifecycle with `status`, `superseded_by` and an absolute `stale_after` instant.[^okf-spec]
YCoding validates frontmatter against a schema derived from the specification text at upstream revision `527e81aff55992be21507e97004286789126f88c`, and the derived schema is unofficial.[^memory-doc]

## Scopes

Repository memory is one collection per local Git repository, keyed by `repo_` plus the SHA-256 of the canonical Git common-directory path, so the main checkout and every linked worktree share it and separate repositories stay isolated even when their remotes match.[^memory-doc][^worktree]
Shared knowledge is a second bundle that spans repositories, and its operations stay available outside Git.[^memory-doc]
The default base is `<data>/memory`, with `memory/repository/repo_<sha256>/` and `memory/knowledge/` beneath it.[^memory-doc]

## Explicit Authorized Writes

YCoding concepts enter memory through explicit, permission-checked writes by the `memory` tool, and every write, supersede, retire, delete, restore, purge, graph export, model install and applied vacuum needs `memory_write` plus a `file_mutation` guardrail reservation on the collection root.[^memory-doc][^tool]
A managed write needs a body, at least one source with an id and a resource, an explicit `verified` field and at least one tag, and every declared source id must be cited by a `[^id]` footnote in prose.[^memory-doc]
The harness stamps `generated` authorship and never accepts a new verification event or a human actor from an agent.[^memory-doc]
Only explicit writes can add concepts. A repository finding submitted with `x-ycoding-validation` is checked against the cited Markdown line and its SHA-256 before the worker commits it. The worker rechecks the submitting Session and its permissions and cannot replace a conflicting concept or add a verification. Harness² keeps its lessons separately.[^memory-doc]
YCoding never extracts concepts from Session transcripts, and compaction summaries are never written to memory.[^memory-doc]

## Automatic Recall

Automatic recall reads the repository collection only, needs memory enabled, the `memory` tool in the request and `allow` for both `memory` and `memory_read`, and never selects shared knowledge.[^recall][^memory-doc]
An explicit `search` or a `/suggest` or `/prompt` request can read the `knowledge` scope when the user selects it.[^memory-doc]
[Cue and Recall](./cue-recall.md) ranks the candidates, records the receipt and restores the selection.[^arch-doc]

## Separate From Other Stores

Session history holds what happened and lives in the core store, OKF memory holds verified durable concepts as Markdown files, the provider prompt cache is the provider's own prefix reuse, and compaction writes a Session checkpoint and one summary.[^memory-doc]
Only OKF memory's repository collection feeds automatic recall.[^memory-doc]

Meeting observations, findings and work links belong to `meetings.redb`, not to memory. Their retention is separate from YMinutes packages and linked Session histories. Inspected paths can cue existing lessons without turning a transcript into a concept.[^memory-doc]

Project continuity reads the Project work book and Board, not Session scratchpads. An explicit checkpoint belongs to its unresolved assignment. It is not an OKF concept, a Recall reference or an instruction to execute.[^memory-doc]

## Lifecycle and Storage

A replacement write passes the current digest and a stale digest overwrites nothing.[^memory-doc]
`supersede` and `retire` mark a concept deprecated and keep it readable, and recall treats it as non-current.[^memory-doc]
Delete moves an exact digest-checked entry to recoverable trash, and restore, purge and vacuum need the current digest.[^memory-doc]
The root `index.md` carries `okf_version: "0.3"`, and a mutation refreshes the managed indexes, the log and the graph of its own collection.[^memory-doc]
Semantic ranking uses a local embedding profile. `memory` with `model-install` installs only the active profile with explicit authorization. `scope` selects the collection for access checks, not a model. Status distinguishes installed files, loaded revision and scoped coverage. Local `cue.profile` controls staging and rollback.[^memory-doc]

## Related Concepts

- [Cue and Recall](./cue-recall.md)
- [Harness² Lessons](./harness.md)
- [Component Architecture and Ownership](./architecture.md)
- [Configuration Surfaces](./configuration.md)

[^memory-doc]: repo:///docs/memory.md
[^okf-spec]: Open Knowledge Format specification
[^worktree]: repo:///apps/core/src/platform/worktree/mod.rs
[^tool]: repo:///apps/core/src/tools/builtin/memory.rs
[^recall]: repo:///apps/core/src/session/recall.rs
[^arch-doc]: repo:///docs/architecture.md
