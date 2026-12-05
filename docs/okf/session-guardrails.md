---
type: Workflow
title: Session Guardrails
description: YCoding Session guardrails review or deny high-impact actions for a whole
  root Session family, as a layer separate from agent permissions.
tags:
- guardrails
- root-session-family
- review
- custom-rules
- capacity-limits
sources:
- id: runtime-doc
  resource: repo:///docs/runtime.md
- id: guardrail-ops
  resource: repo:///docs/guardrails-and-provider-usage.md
- id: spec-v2
  resource: repo:///specs/session-guardrails.md
- id: arch-doc
  resource: repo:///docs/architecture.md
generated:
  by: ycoding/0.14.0
  at: '2026-12-05T09:06:45Z'
verified: []
---

## Independence from Permissions

YCoding guardrails review or deny high-impact actions for the whole root Session family, independent of permissions.[^arch-doc] In YCoding, permissions and guardrails are separate layers, and an approval in one never widens the other.[^arch-doc]

## Classification

YCoding guardrail classification is deterministic code plus `guardrails/*.md` custom rules, where standard catastrophic rules deny and hard rules require review.[^arch-doc] YCoding guardrail evaluation starts with an unoverrideable standard catastrophic deny.[^spec-v2] A YCoding custom rule with the decision `hard_review` is normalized to a review request with `hardReview: true`.[^spec-v2]

## Path Review

YCoding's ordinary standard review is the outside-repository path review, which is not an operating-system sandbox, and nothing inside the repository triggers it.[^spec-v2]
A `file_mutation` that targets a path outside the repository requires ordinary review, and so does a shell command whose working directory, `cd` target, operand, redirection target or `--option=value` path resolves outside the repository.[^spec-v2]
Recognized read-only shell commands are exempt even when they name outside paths, read-only tools are not guarded, and reading outside the repository stays governed by the `external_directory` permission.[^spec-v2]
Every checkout of the repository, including linked worktrees, temporary roots, and YCoding's own config, data, cache, state, temporary, bin, log and repos directories count as inside.[^guardrail-ops]
The matcher is bounded and does not detect paths produced by substitution, `sh -c` payloads, `eval`, `xargs`, `find -exec`, scripts or programs that write outside the repository without naming the path.[^spec-v2]

## Guardrails YOLO

Root guardrails YOLO in YCoding allows an action before classification, without a verifier, grader or review prompt, while shell and subagent capacity reservations remain enforced.[^spec-v2] Permissions YOLO in YCoding is a different category: it allows ask and explicit-decision requests, including one a human rejected earlier, and a Project coordinator deny, a configured deny and a permission-ceiling deny are evaluated before the YOLO allow and still refuse the request.[^guardrail-ops][^spec-v2]

## Mediation at the Tool Boundary

A YCoding file-editing tool calls `LeafPolicy::reserve` for `file_mutation` before it writes, and the guardrail service classifies the action for the root Session family.[^arch-doc] A YCoding guardrail review emits the live event `guardrail.asked`, a client answers with `session.guardrail.request.reply`, and the service emits `guardrail.replied`.[^arch-doc] YCoding records `session.guardrail.decided.1` when a guardrail request is settled automatically, under YOLO, by closing it or by reconsideration, and `session.guardrail.approved.1` for a guardrail Always approval.[^arch-doc] Approval reuse in YCoding is a saved permission rule from an `always` reply and a directory-scoped guardrail Always approval.[^arch-doc]

## Capacity

YCoding guardrail defaults are 8 running shells, 8 running subagents and 16 pending reviews per root Session family, and reservations release after success, failure, cancellation or interruption.[^guardrail-ops]

## Restart

A pending YCoding guardrail wait is an in-memory entry that is lost with the runtime process, and nothing asks again.[^arch-doc] A deferred YCoding review item is durable, and startup delivers decisions that were made and not yet delivered.[^arch-doc]

## Related Concepts

- [Session Execution and Autonomy](./session.md)
- [Durable Background Subagents](./subagents.md)
- [Component Architecture and Ownership](./architecture.md)
- [Configuration Surfaces](./configuration.md)

[^arch-doc]: repo:///docs/architecture.md
[^spec-v2]: repo:///specs/session-guardrails.md
[^guardrail-ops]: repo:///docs/guardrails-and-provider-usage.md
