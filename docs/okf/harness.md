---
type: Architecture
title: Harness² Lessons
description: YCoding Harness² saves at most one lesson after a run that contains an
  observed contrast, offers active lessons for the same failure or path, measures
  them against withheld matches, and grants no tool access.
tags:
- harness
- lessons
- reflection
- guidance-not-permission
- worktree-sharing
generated:
  by: agent:ycoding
  at: '2026-12-29T13:49:08+00:00'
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

YCoding Harness² makes no model call before or during a run, and a run without a contrast makes no reflection request and no event.[^harness-doc][^engine]
A contrast is a tool failure later fixed, a denial, a user correction, reopened rework or a failed Step later fixed, and one run teaches at most one lesson.[^signal]
A lesson starts as a candidate, becomes active when the same failure is seen again, and is retired after 30 days unused or when its failure returns in more than half of at least 10 deliveries.[^ledger]
The store holds 900 lessons per repository, archives the lowest ranked before it saves a new one, and is shared by every agent and worktree of the repository.[^ledger][^production]

## Delivery and Proof

Harness² offers active lessons to Cue and Recall. Matching guidance is separate from the system prompt.[^harness-doc][^engine]

In [Meeting review](./meeting-intelligence.md), the configured analysis model performs inference. Only host-inspected project paths can cue a lesson, not a path mentioned in the transcript. This tool-free agent neither requests helper ranking nor teaches lessons from the discussion. The analysis Session’s Recall receipts record delivery or abstention.[^harness-doc]
One match in five is withheld and recorded, and no benefit is claimed before both groups hold 30 matches.[^ledger]

## Configuration and Authority

Harness² is on only for a Git Location whose `harness` object is present, enabled and not in `disabled` mode; settings of earlier versions are accepted and have no effect.[^config][^production]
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
