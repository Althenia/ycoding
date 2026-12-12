---
type: Architecture
title: Harness² Guidance Revisions
description: YCoding implements Harness² as immutable, repository-shared guidance
  revisions that refine a task through baseline, propose, authorize, probe, compose,
  adopt and reflect, and that grant no tool access.
tags:
- harness
- guidance-revisions
- propose-probe-compose
- guidance-not-permission
- worktree-sharing
generated:
  by: agent:ycoding
  at: '2026-12-11T07:53:25Z'
verified: []
sources:
- id: harness-doc
  resource: repo:///docs/harness.md
- id: arch-doc
  resource: repo:///docs/architecture.md
- id: upstream
  resource: https://github.com/google-research/harness2
  title: google-research/harness2 repository
- id: paper
  resource: https://arxiv.org/abs/2610.14224
  title: 'Harness^2: Recursive Agent Harnessing for an Open World'
- id: engine
  resource: repo:///apps/core/src/harness/engine.rs
- id: component
  resource: repo:///apps/core/src/harness/component.rs
- id: rules
  resource: repo:///apps/core/src/harness/rules.rs
- id: store
  resource: repo:///apps/core/src/harness/store.rs
- id: settings
  resource: repo:///apps/core/src/harness/settings.rs
- id: config
  resource: repo:///apps/core/src/session/harness_config.rs
- id: hooks
  resource: repo:///apps/core/src/session/runner/harness_hooks.rs
- id: worktree
  resource: repo:///apps/core/src/platform/worktree/mod.rs
- id: production
  resource: repo:///apps/runtime/src/production.rs
- id: launch
  resource: repo:///apps/runtime/src/launch.rs
- id: comparison
  resource: repo:///apps/core/src/harness/comparison.rs
- id: session-removal
  resource: repo:///apps/core/src/session/removal.rs
- id: session-cleanups
  resource: repo:///apps/core/src/session/cleanups.rs
---

## Relationship to the Research

YCoding implements Harness² in Rust in `apps/core/src/harness`, following the structure of Google Research's Harness² framework.[^harness-doc][^paper]
The upstream project is a separate Python framework under the Apache-2.0 license that runs OpenCode or Codex executors on professional benchmarks, and its README states that it is not an officially supported Google product.[^upstream]
YCoding does not vendor, call or depend on the upstream code.[^harness-doc]

YCoding borrows the eight editable components, a contrastive Propose–Probe–Compose step for the current task that scales as parallel candidates or sequential steps, and persistent lessons that guide later tasks.[^upstream][^harness-doc]
The YCoding engine, its content-addressed revision store, the authorization ceiling, the YCoding Session hooks, the durable `session.harness.*` events, the `adaptive` and `disabled` modes and the token, latency and `min_signals` settings are YCoding's own.[^harness-doc]
A YCoding probe is a helper-model dry run under an agent whose permissions are all denied, and no tool executes, while the research probes with real executions.[^harness-doc][^upstream]
The benchmark gains in the research are not YCoding measurements, and YCoding's dry-run comparisons establish no task-quality gain.[^harness-doc]

## Stages

A YCoding task runs baseline, propose, authorize, probe, compose and adopt before its first Step, and reflects after the run settles.[^harness-doc][^hooks]
The engine's event stages are Baseline, Propose, Probe, Compose and Adopt, and authorization is a rules check that the engine applies while screening candidates and again while judging a composition.[^component][^engine]
The baseline dry-runs the task text under the starting harness, and the proposer returns up to `steps` candidate edit sets, from which the engine drops candidates for another base, duplicates and empty edits.[^engine]
Authorization checks every edit against the ceiling, and a candidate with any rejected edit is dropped whole.[^engine][^rules]
Each remaining candidate is probed in chunks of up to `max_concurrency`, and `sequential` mode probes one at a time.[^engine]
Composition keeps an edit only when a probed candidate contains it and a contrast with non-empty `better` evidence and a non-empty observation supports it, and it authorizes the edit again.[^engine]
The production runtime probes the exact composition again and records an advisory verdict; a dry run cannot publish a version or install proposed guidance.[^engine][^production][^harness-doc]
An independent fixture oracle can exercise adoption against an isolated version store; publication still compares against the head read at the start.[^engine][^harness-doc]
After the run settles, the runner reflects, and the engine records experiences whose cues, lessons and evidence it normalizes.[^hooks][^engine]

## Components

The eight YCoding harness components are `system-prompt`, `guardrails`, `memory`, `tool-guidance`, `subagents`, `skills`, `scripts` and `plugins`.[^component]
Every item renders as a part headed `## Harness <component>` followed by `### <key>`, and the reserved key `canonical:user:AGENTS.md` is never rendered into Step guidance.[^hooks]

## Modes

YCoding requires a completed native baseline to compare. Adaptive mode screens it using the signal threshold or recalled, settled failure evidence; parallel mode evaluates one round; sequential mode runs one probe at a time and needs a verified revision to start another round. Disabled mode runs nothing.[^engine][^harness-doc]
A configured `harness` object defaults to mode `sequential`, 1 candidate per round, 2 concurrent probes, 1 round, 200,000 tokens, 600,000 ms of latency, `min_signals` 2 and `recall_limit` 5.[^settings][^config]
YCoding installs harness hooks only for a Location in a Git repository whose `harness` object is present, enabled and not in `disabled` mode.[^harness-doc][^production]

## Immutable Revisions

A YCoding harness version id is `hv_` followed by 32 hexadecimal characters of the SHA-256 of its parent id and its canonical harness.[^rules]
The version store keeps one JSON file per version and a `current` pointer, rejects a stored version whose id does not reproduce from its parent and harness, and fails a publish with a conflict when the current id differs from the expected head.[^store]
The YCoding runtime stores versions under `<data>/repositories/<repo_id>/harness/`, where `repo_id` is `repo_` plus the SHA-256 of the canonical Git common-directory path, so every linked worktree of one repository shares one revision store.[^worktree][^production][^harness-doc]

## Evidence and Authorization

The YCoding ceiling lists the skill, agent, plugin and script keys that an edit may set or remove, limits one item to 4,096 bytes and a harness to 64 items by default, requires a rationale on every edit, and lets a guardrail item be added but never replaced or removed.[^rules][^config]
Reflection evidence comes from the runtime and not from the model: the runner builds references from settled tool calls and Goal status, and the model can cite only those exact references.[^harness-doc][^engine]
An experience must cite a settled fact, not just an observation, Session or Step identifier. Without a matching fact it is assumed, capped at 0.5, and excluded from later guidance.[^engine][^hooks]
Local paired reports link opaque finding, candidate and composition IDs and distinguish missing evidence, advisory dry runs and fixture verification. They neither attest to imported claims nor approve an edit.[^harness-doc]
The harness reads the operator approval file `approvals.json` and has no code path that writes it.[^harness-doc]

## Paired Dry-Run Evidence

A native comparison records the measured baseline and candidate outcomes, estimated tokens and elapsed time for a matched dry run. Unavailable or unmeasured pairs do not produce a delta. Composition verification records which eligible candidates supplied its edits. Comparison receipts contain no Session or run identifiers. Managed cleanup runs at startup, hourly and before comparison writes; it removes owned legacy receipts that carry a Session or run link, expires receipts after seven days, and keeps at most 256 completed receipts per repository. This sweep does not depend on Session deletion or alter independent operator knowledge.[^harness-doc][^comparison][^session-cleanups][^session-removal]

`harness report` refuses native receipts that lack a current recording time or contain a legacy Session or run identifier. It does not modify the input file.[^harness-doc][^comparison]

`harness report` separates synthetic fixtures from observed pairs, reports no measured monetary cost for native estimates, and never establishes task-quality improvement or authorizes an adoption. Operational preparation timing, round counts and guidance byte counts describe activity rather than quality.[^harness-doc]

## Guidance Is Not Permission

Publishing a YCoding harness revision changes only the text that `harness_hooks::apply` appends to a Step's system prompt, and it grants no tool access, edits no configuration value or permission rule, and activates no script or plugin.[^hooks][^harness-doc]
The `scripts` and `plugins` ceilings decide only which keys may exist as guidance items, and nothing runs or loads those items.[^rules][^harness-doc]
The native guardrail policy never reads a harness item, and tool calls are admitted by the guardrail service with the YCoding Session, the action and its resources.[^harness-doc]
Canonical resource adoption and Rust plugin initialization run only through the explicit operator commands `ycoding-runtime harness adopt` and `ycoding-runtime harness plugin-init` with an exact approval record, and both need enabled Harness² on Linux.[^launch][^harness-doc]

## Related Concepts

- [Cue and Recall](./cue-recall.md)
- [Repository Memory and OKF](./memory.md)
- [Component Architecture and Ownership](./architecture.md)
- [Session Guardrails](./session-guardrails.md)

[^harness-doc]: repo:///docs/harness.md
[^paper]: Harness^2: Recursive Agent Harnessing for an Open World
[^upstream]: google-research/harness2 repository
[^hooks]: repo:///apps/core/src/session/runner/harness_hooks.rs
[^component]: repo:///apps/core/src/harness/component.rs
[^engine]: repo:///apps/core/src/harness/engine.rs
[^rules]: repo:///apps/core/src/harness/rules.rs
[^production]: repo:///apps/runtime/src/production.rs
[^settings]: repo:///apps/core/src/harness/settings.rs
[^config]: repo:///apps/core/src/session/harness_config.rs
[^store]: repo:///apps/core/src/harness/store.rs
[^worktree]: repo:///apps/core/src/platform/worktree/mod.rs
[^comparison]: repo:///apps/core/src/harness/comparison.rs
[^session-cleanups]: repo:///apps/core/src/session/cleanups.rs
[^session-removal]: repo:///apps/core/src/session/removal.rs
[^launch]: repo:///apps/runtime/src/launch.rs
