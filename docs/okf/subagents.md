---
type: Workflow
title: Durable Background Subagents
description: YCoding subagents are managed child Sessions that run in the background
  under an inherited deny ceiling, with durable notifications and restart recovery
  by the managed service.
tags:
- subagents
- managed-child-session
- permission-ceiling
- orchestration
- restart-recovery
sources:
- id: runtime-doc
  resource: repo:///docs/runtime.md
- id: product-dir
  resource: repo:///docs/product-direction.md
- id: guardrail-ops
  resource: repo:///docs/guardrails-and-provider-usage.md
- id: agents
  resource: repo:///AGENTS.md
- id: arch-doc
  resource: repo:///docs/architecture.md
generated:
  by: agent:ycoding
  at: '2026-12-31T08:29:05+00:00'
verified: []
---

## Managed Child Sessions

The YCoding `subagent` tool launches a managed child Session through orchestration, and a child always runs in the background.[^arch-doc] A YCoding managed child is a bound Session with a `parentID`.[^arch-doc] YCoding has no synchronous subagent result path.[^agents]

`subagent_control list` includes the same optional `pinnedAt` value as the direct-child Session page. The tool lists tasks in creation order; the page ranks pinned children first. Both omit archived terminal children, but active work stays visible. Restoring a stopped child returns the same task without restarting it or changing ownership.[^runtime-doc]

## Ceilings and Nesting

A YCoding child's permission ceiling is the union of every deny in its parent's ceiling and the calling agent's rules, and allows never propagate.[^arch-doc] A YCoding `subagent` launch is refused when the caller's depth reaches `experimental.subagent_depth`, whose default is 1, so a child cannot start children unless configured.[^runtime-doc] A YCoding agent whose mode is `subagent` also receives final deny rules for `subagent` and `subagent_control`, and other agents launched as children keep their own `subagent` rules.[^guardrail-ops] A launch that the runtime refuses records one durable `coordination.subagent.request.blocked.1` event on the requesting YCoding Session with the reason `concurrency-ceiling`, `agent-missing`, `permission-denied`, `project-paused` or `route-unavailable`, and it creates no child Session or task.[^runtime-doc]

## Built-in Agents

The default selectable YCoding primary agent is `god`, and the selectable primary built-ins are `GSD`, `architech`, `god` and `yangi`.[^runtime-doc] The YCoding built-ins `occam`, `omoikane`, `wittgenstein` and `zeus` use the `general` subagent permission defaults.[^runtime-doc]

## Lifecycle and Controls

A YCoding parent receives durable notifications of eight kinds, `question`, `completed`, `failed`, `cancelled`, `lost`, `resumed`, `progress` and `handback`.[^arch-doc] Live outbox notifications, including `progress` and `handback`, and runtime notices such as finished shell jobs share the same wake gates when still pending and un-reverted: a root Session or a `running` task wakes, a `completed` or `supervising` task returns to `running` and wakes when no open review blocks resume, and waiting, held, terminal, reverted or review-blocked tasks are not resumed (`resume: false` wakes nothing); restart-loss notifications (`lost` after restart) are admitted without a wake when the parent next starts execution.[^runtime-doc] A parent can stop silently after observing only `handback`, `progress` or TeamView updates, while a `completed` notification or internal tool-result follow-up can stop silently only while an active child or an outstanding shell job of that Session or a wakeable descendant remains; the last completion needs an answer. A direct user prompt still requires a reply after tools, even while a child or shell runs.[^runtime-doc] A YCoding parent controls only its direct children: it can send with `steer` or `queue`, answer, cancel, resume and switch model.[^arch-doc] YCoding subagent task states are `starting`, `running`, `waiting`, `paused`, `supervising`, `cancelling`, `cancelled`, `completed`, `failed` and `lost`.[^arch-doc] A YCoding owner with attached members settles to the non-terminal state `supervising`, which is neither model execution nor user waiting.[^runtime-doc] Running children receive a status, blocker and ETA request every ten minutes. Omitted or `null` `timeout` means no child runtime deadline. A limit of 1 through 86,400,000 ms interrupts the child on expiry and notifies the parent of failure.[^runtime-doc]

A matching local client can pause a running child at a Step boundary. The child stays active but does not count as running or waiting for an answer. A restart leaves it paused. Resume preserves the run and pending input. A retry of a failed or cancelled child starts a new run.[^runtime-doc]

The terminal can remove eligible finished agents from the current page. The confirmation names the parent, each direct child, its revision and run. The runtime rechecks protection and returns per-target results. This does not stop the parent, remove siblings outside the selection or select shell jobs.[^runtime-doc]

## Projects

Enrollment through `project create`, `coordination.create` or `coordination.update` copies only the Master’s effective permissions, guardrails and answers modes. Attachment preserves those modes. Project members never inherit execution from the Master: a new root starts in the saved `autonomy.defaults.execution` (`sandboxed` when unset), whatever the Master uses, and existing roots keep their execution mode. An optional initial `outcome` on `coordination.create` (non-whitespace, up to 2,000 UTF-16 code units; omitted when unset) persists atomically as inert Project metadata returned in Project detail and never creates tracked work, Goals, permissions, prompts or automatic dispatch.[^runtime-doc]

In a YCoding Project, a managed subagent of the Master that is recorded as a member's owner acts as Supervisor for that member, and every other Session that owns no member is an Executor.[^arch-doc]
The Master and live recorded supervisor can check a member’s effective settings, pending input, background work, open family reviews and Goal status with `project status`. Inactive Projects, archived or suspended members and staged reverts block recovery of admitted input.[^runtime-doc] This does not expose objective text or settle work.[^runtime-doc]
Every Session in the Master's family is a Project coordinator, and the permission service denies a coordinator's `edit` requests and every `shell` command that is not recognized as read-only ahead of every other rule and mode.[^arch-doc]

With Defer on, an ordinary review does not prevent independent child or member notices, already admitted Project input or due Master work from waking an eligible recipient. Live waits still gate due work. A supervising or completed owner needs a pending notice, an eligible wake and no staged revert. Recovery holds block resumption even with Defer on.[^runtime-doc]

The Master can remove a member unless work is running now in its family: an executing Session or a running job. The refusal names each, and Stop and remove interrupts and cancels them first. Removal settles the member's unfinished Board tasks as cancelled, consumes no notice or queued input and wakes no Session.[^runtime-doc]

## Project Tasks

A YCoding Project `send` admits a pending member input and defaults to `queue`, and a plain send is refused at once when the member has a live pending request or the Project's concurrency limit is full.[^arch-doc]
A `send` with `taskTitle` or `dependsOnTaskIDs` records a durable Board task in the state `queued`, and Board task states are `queued`, `blocked`, `running`, `waiting`, `completed`, `failed` and `cancelled`.[^arch-doc]
The Project dispatches a queued task once its dependencies completed, the Project is active and the member can take work, and each task has `recorded`, `dispatched`, `admitted` and `settled` receipts.[^arch-doc]
After shutdown, a new authorized assignment to an eligible idle member can wait for dependencies or capacity in the same runtime. Startup and retries do not lift suspension. A promoted assignment keeps its outcome across synthetic notices, including shell completions. A replacement prompt or interruption cancels it.[^runtime-doc]
Member notifications go to the member's recorded owner, material items escalate to the Master when no live owner exists, and YCoding Projects have no lease controls.[^arch-doc]

The Master reads up to 64 open items by priority or looks up one open or archived item by `workID`. Retrying the original definition does not reopen a closed item.[^runtime-doc]

The Master links each attempt to a fresh Board task from the recorded supervisor. For a responsibility, the supervisor uses the attempt’s `checkTaskID` as `messageID`, so the check is excluded from rechecks even before linking. A successful task is ready for review, not proof of acceptance. Verification requires the current revision, linked `taskID` and evidence of the Master’s independent check. Rework needs a fresh task. Cancelling tracking does not interrupt execution.[^runtime-doc]

Verification closes an assignment, puts a responsibility on watch for later successful Board work other than responsibility checks, or schedules a routine’s next future tick. Missed intervals coalesce. At startup and every 30 seconds, the runtime checks active Projects and can queue one synthetic notice covering several actionable items. The notice grants no authority and does not replay interrupted work.[^runtime-doc]

After context loss, `project continuity` gives the current Master a bounded snapshot of outcomes, ownership, pending operations and evidence. A live supervisor sees only its assigned members; a member root receives only its own work in model context. A scoped decision supersedes the current value for that key, and a checkpoint is a short unresolved fact, never proof or authorization. Session scratch stays separate.[^runtime-doc]

## Restart

Only the YCoding managed service recovers managed child Sessions after a restart.[^arch-doc] Depending on its state, a recovered YCoding child task stays waiting on a durable question, becomes `lost`, is completed from its final text, is held behind a durable `recovery` review item when dispatched tools have unknown effects, or runs one new Step from projected history.[^arch-doc] A held child stays `waiting`, and task reads mark its question `deferred` because the `recovery` item owns it, so clients offer only that item's typed Continue or Stop.[^runtime-doc] In other runtime modes YCoding marks dead-owner tasks `lost`, except a paused task or a waiting task with a complete durable question.[^arch-doc] YCoding subagent indicators come from durable state and are correct after a reconnect or restart without opening each child.[^agents]

## Remote family refresh

Office refreshes a visible family on status and action notifications, not a periodic sampling timer. A current read may publish before one coalesced follow-up. Transient errors retain previously reported members and schedule a retry.[^runtime-doc]

## Related Concepts

- [Session Execution and Autonomy](./session.md)
- [Session Guardrails](./session-guardrails.md)
- [Component Architecture and Ownership](./architecture.md)

[^arch-doc]: repo:///docs/architecture.md
[^agents]: repo:///AGENTS.md
[^runtime-doc]: repo:///docs/runtime.md
[^guardrail-ops]: repo:///docs/guardrails-and-provider-usage.md
