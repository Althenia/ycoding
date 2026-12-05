---
type: Workflow
title: Session Execution and Autonomy
description: A YCoding Session admits prompts durably before execution, drains one
  at a time in the runtime process, and applies independent autonomy modes to permissions,
  guardrails and answers.
tags:
- prompt-admission
- execution-ownership
- autonomy-modes
- goal
- restart-recovery
sources:
- id: runtime-doc
  resource: repo:///docs/runtime.md
- id: arch-doc
  resource: repo:///docs/architecture.md
- id: product-dir
  resource: repo:///docs/product-direction.md
- id: spec-v2
  resource: repo:///specs/session.md
- id: agents
  resource: repo:///AGENTS.md
generated:
  by: ycoding/0.14.0
  at: '2026-12-05T09:06:45Z'
verified: []
---

## Durable Admission

YCoding admits a prompt in one store transaction that appends the durable event `session.input.admitted`, inserts the `session_pending` row and inserts a `session_admission_receipt` row before any model work starts.[^arch-doc] Reusing an input ID returns the first admission, and reuse across YCoding Sessions or input kinds is a conflict.[^arch-doc] A YCoding request that sets `resume: false` admits the input without waking execution.[^arch-doc]

## Execution Ownership

`Execution::wake` hands a YCoding Session to the run coordinator, which keeps one drain entry per Session ID so that a second wake for a running Session sets a pending-wake flag while different Sessions drain concurrently.[^arch-doc] YCoding Session execution ownership is process-local, and every runtime that opens a store file takes its lock file so a second runtime cannot open the same store.[^arch-doc]

## Prompt Delivery and Promotion

YCoding prompts steer by default, and a `queue` input stays pending until its Session would go idle.[^arch-doc] At a Step boundary the YCoding runner promotes every `steer` input plus at most one `queue` input, and promotion inserts the message row and deletes the pending row in the same write.[^arch-doc] YCoding records `session.input.consumed` as a separate fact after the first provider stream event.[^arch-doc]

## Steps

One YCoding Step is one logical model call with one provider stream call per physical attempt, and every Step that records a start records exactly one end or failure.[^agents]

## Autonomy

YCoding autonomy holds one mode per category, `permissions`, `guardrails` and `answers`, each `manual`, `auto` or `yolo`, plus `defer` and an optional Goal.[^arch-doc] Permissions YOLO in YCoding immediately allows ask and explicit-decision requests and never overrides a Project coordinator deny, a configured deny or a permission-ceiling deny, which are evaluated before the YOLO allow.[^runtime-doc][^spec-v2] Guardrails YOLO admits an action before classification, and answers YOLO settles questions with evaluator output or a deterministic fallback.[^arch-doc] Advisory `decision` judgments in YCoding never count as approval, a user answer or proof of completion.[^agents]

`/goal` sets a durable YCoding Goal with states `active`, `completed`, `stopped` and `exhausted`, three reports of no progress exhaust it by default, and continuation runs when an execution drain settles and waits while a child, an open family review or a shell is active.[^arch-doc]

## Restart

After a restart the YCoding runtime records an interrupted root execution as failed and does not resume it, and it has no startup step that wakes a Session because its Goal is active.[^arch-doc] YCoding startup wakes a Project member that has eligible admitted input, and other admitted inputs wait for the next wake.[^arch-doc]

## Current Behavior and Proposals

YCoding has no shell sandbox backend, so `shell_sandbox: "required"` rejects execution and `optional` runs unsandboxed with a warning.[^arch-doc]
YCoding has no Session-scoped command-prefix approvals, and approval reuse is a saved permission rule from an `always` reply and a directory-scoped guardrail Always approval.[^arch-doc]
YCoding has no configuration-only guardrail system, because the standard and hard rules are code and custom rules are Markdown files layered on top.[^arch-doc]
YCoding does not recover an active Goal after a restart: startup has no step that resumes a Goal, and a Goal continues only when an execution drain settles.[^arch-doc]
Unmerged branches, working-tree changes, plans and backlog files are not current behavior.[^arch-doc]

## Compaction and Transcript

YCoding compaction writes a Session checkpoint and summary and is neither memory nor Recall.[^arch-doc] The YCoding TUI opens a Session from a newest-window `session.snapshot`, pages older history with the snapshot cursor, and discards durable events at or below the watermark.[^agents]

## Related Concepts

- [Component Architecture and Ownership](./architecture.md)
- [Session Guardrails](./session-guardrails.md)
- [Durable Background Subagents](./subagents.md)
- [Session Operations and Durable Events](./session-protocol.md)
- [Provider Integration and Cache](./provider-integration.md)
- [Cue and Recall](./cue-recall.md)

[^arch-doc]: repo:///docs/architecture.md
[^agents]: repo:///AGENTS.md
[^runtime-doc]: repo:///docs/runtime.md
[^spec-v2]: repo:///specs/session.md
