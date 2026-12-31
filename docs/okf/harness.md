---
type: Architecture
title: Harness² Lessons
description: Harness² separates repository lessons, verified first-pass checks and
  independently enabled experiments. Delivery alone does not establish benefit.
tags:
- harness
- lessons
- reflection
- guidance-not-permission
- worktree-sharing
generated:
  by: agent:ycoding
  at: '2026-12-31T02:36:52+00:00'
verified: []
sources:
- id: harness-doc
  resource: repo:///docs/harness.md
- id: signal
  resource: repo:///apps/core/src/harness/signal.rs
- id: ledger
  resource: repo:///apps/core/src/harness/ledger.rs
- id: engine
  resource: repo:///apps/core/src/harness/engine.rs
- id: config
  resource: repo:///apps/core/src/session/harness_config.rs
- id: production
  resource: repo:///apps/runtime/src/production.rs
---

## Lessons

The runner can open a checkpoint without asking a model for advice. Reflection runs in the background only after an authorized contrast. A clean run can still record lifecycle events or contribute consented observations of completed checks.[^harness-doc][^engine]
A corrected tool failure or reopened rework with a usable path can teach at most one lesson per run. A denial, interruption or user message alone cannot.[^signal]
A new lesson stays a candidate. Repeated saves and matching cues never promote it. Only previously active lessons can be offered. A lesson idle for more than 30 days retires. Failure counts alone do not measure a treatment effect.[^ledger][^harness-doc]
The store holds 900 lessons per repository, archives the lowest ranked before it saves a new one, and is shared by every agent and worktree of the repository.[^ledger][^production]

## Delivery and Proof

Harness² offers active lessons to Cue and Recall. Matching guidance is separate from the system prompt.[^harness-doc][^engine]

In [Meeting review](./meeting-intelligence.md), the configured analysis model performs inference. Only host-inspected project paths can cue a lesson, not a path mentioned in the transcript. This tool-free agent neither requests helper ranking nor teaches lessons from the discussion. The analysis Session’s Recall receipts record delivery or abstention.[^harness-doc]
Core assigns a Session family only after matching, access checks, deduplication and budget fit. Roughly one family in five is a control. Children and retries keep the same arm. The 24-hour comparison separates assignment, confirmed transport and exposure from later outcomes. Missing follow-up is unknown.[^ledger][^harness-doc]

## Checks and experiments

With consent, matching completed Cargo or Bun checks can support a first-pass observation. A skipped, partial, repeated or failed check is not a win. A receipt-first prediction can match a different root before any file access. It adds no prompt text and skips no check. Only a returned, nonempty History result reused after a scan qualifies. An omitted result, changed source or missing proof of reuse cannot support a prediction. The verified check still counts independently. A later matching sequence is not proof of savings.[^harness-doc]

`ycoding-runtime harness discover` compares source reads on three disjoint groups of committed concepts. An independent check validates the result before transfer and evaluation. `learning` reports costs and the next decision. The source policy and the metered rebuild guidance from `start` share a budget but have distinct rollback revisions. An isolated result changes neither user configuration nor ordinary Sessions. Trial results never automatically promote a canary. Historical canaries remain auditable and manually reversible but supply no guidance.[^harness-doc]

## Configuration and Authority

Lesson learning and delivery require a Git Location with explicit `harness.enabled: true` outside `disabled` mode. Trials are separately off by default and use sequential mode when no mode is specified. Only a trusted global operator file can enable `trials`; a legacy `adaptive` choice does not opt in. Other configuration can narrow the limits.[^config][^production][^harness-doc]
A lesson is text and grants no tool access, permission or configuration change; canonical resource adoption and Rust plugin initialization run only through explicit operator commands with an exact approval record.[^harness-doc]

## Related Concepts

- [Cue and Recall](./cue-recall.md)
- [Repository Memory and OKF](./memory.md)
- [Component Architecture and Ownership](./architecture.md)
- [Session Guardrails](./session-guardrails.md)

[^harness-doc]: repo:///docs/harness.md
[^engine]: repo:///apps/core/src/harness/engine.rs
[^signal]: repo:///apps/core/src/harness/signal.rs
[^ledger]: repo:///apps/core/src/harness/ledger.rs
[^production]: repo:///apps/runtime/src/production.rs
[^config]: repo:///apps/core/src/session/harness_config.rs
