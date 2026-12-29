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
  by: agent:ycoding
  at: '2026-12-29T17:49:45+07:00'
verified: []
---

## Independence from Permissions

YCoding guardrails review or deny high-impact actions for the whole root Session family, independent of permissions.[^arch-doc] In YCoding, permissions and guardrails are separate layers, and an approval in one never widens the other.[^arch-doc]

## Classification

YCoding guardrail classification is deterministic and driven solely by `guardrails/*.md` rules loaded from configuration (`allow`, `ask`, or `deny`), with no code-owned built-in classifier or hard/normal review split.[^arch-doc][^spec-v2] On backend startup and global config initialization, YCoding creates missing default rule files in the global `guardrails/` directory (`destructive-git.md`, `force-push.md`, `destructive-sql.md`, `home-root-deletion.md`, `dangerous-removal.md`, `inline-script-execution.md`, `shell-substitution-and-redirection.md`, `privilege-and-system-mutation.md`, `remote-code-and-exfiltration.md`, `dangerous-sed.md`) without modifying existing files.[^guardrail-ops][^spec-v2] An enabled invalid rule file fails closed to an `ask` review (`configuration.invalid`) for mutation-capable tools while read-only tools stay available and matching `deny` rules in that layer still deny.[^spec-v2]

## Guardrails Auto and Approve for me

Guardrails Auto approves every guardrail `ask` review from a readable rule (default dangerous rules and custom rules) deterministically regardless of whether defer is enabled; an invalid-configuration review always waits for a typed decision, while `deny` rules block in every mode and shell and subagent capacity caps remain enforced.[^guardrail-ops][^spec-v2] In Approve for me mode, the hidden `decision` reviewer model evaluates default dangerous and custom `ask` reviews using task context and bounded read-only workspace inspection tools, approving once only when confident (`>= 0.6`) and escalating fail-closed to the user on risk or uncertainty.[^spec-v2]

## Mediation at the Tool Boundary

A YCoding file-editing tool calls `LeafPolicy::reserve` for `file_mutation` before it writes, and the guardrail service classifies the action for the root Session family.[^arch-doc] A live YCoding guardrail review emits the event `guardrail.asked`, a client answers with `session.guardrail.request.reply`, and the service emits `guardrail.replied`.[^arch-doc] With Defer on, an unresolved request stays in Review without prompting. The action remains blocked, but independent work can continue.[^guardrail-ops] YCoding records `session.guardrail.decided.1` (with optional `decidedBy` and tool-call `source` when present, including deferred review-box settlements) when a guardrail request is settled automatically, by closing it, or by reconsideration, and `session.guardrail.approved.2` for a root-family guardrail `always` approval tagged with the execution mode and, for shell reviews, a command scope. Version 1 replays rule IDs. Live shell approvals can settle pending flag variants after rule checks on the original line, unwrapped segments and literal command spelling.[^arch-doc][^spec-v2] Grants created in Sandboxed mode apply only while Sandboxed; grants created in Full Access apply in both modes.[^spec-v2]

At the 500 ms checkpoint, a still-pending review can raise a root-owned **Guardrail approval needed** alert. The terminal defaults to Status only; Include text can add the matching Session title. Event and channel settings still apply. Resolution before the checkpoint suppresses the alert.[^guardrail-ops][^spec-v2]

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
