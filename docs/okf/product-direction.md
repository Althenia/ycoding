---
type: Decision
title: Terminal-First Product Direction
description: 'YCoding is a standalone terminal-first coding agent: one authoritative
  local runtime serves the terminal, Desktop, and web clients with durable execution,
  explicit autonomy, and background orchestration.'
tags:
- product-direction
- local-runtime
- presentation-clients
- autonomy-limits
- release-surfaces
sources:
- id: product-dir
  resource: repo:///docs/product-direction.md
- id: readme
  resource: repo:///README.md
- id: migration
  resource: repo:///docs/ycoding-migration.md
generated:
  by: agent:ycoding
  at: '2027-01-01T12:02:30+00:00'
verified: []
---


## Product Identity

YCoding is a standalone coding agent, and the terminal application is its primary supported surface.[^product-dir]

The terminal opens All screens with F2 or Ctrl+P. Chat, Board and Timeline share one Session. The responsive remote web client controls the same local runtime.[^product-dir]

One local YCoding runtime owns Sessions, repository access, tools, and every model request, and the terminal, the macOS app, and the browser are clients of that runtime.[^readme]

YCoding owns its runtime, terminal experience, package names, configuration, storage, protocol, client, plugin API, and release artifact.[^product-dir]

The canonical executable and process name is `ycoding`, and no compatibility alias for a legacy identifier is currently approved.[^migration]

The product goal is a dependable, highly customizable coding-agent runtime with durable execution state, explicit orchestration, and provider-efficient model usage.[^product-dir]

## Architecture Principles

Five rules hold YCoding together: one authoritative runtime, event-driven clients, durable evidence with explicit recovery, least authority, and four separate records.[^readme]

Clients and the relay hold no canonical state and execute nothing, and a client sends an operation and renders what the event feed of the runtime returns.[^readme]

After a restart the YCoding runtime settles interrupted work as failed and never replays a provider request or a tool call.[^readme]

Guidance, recalled text, and prompt wording grant no authority; only permission rules, guardrail decisions, and explicit replies do.[^readme]

The four records are Session history, OKF memory, Recall, and Harness² guidance, and each has its own owner and storage while none writes into another.[^readme] [Repository Memory and OKF](./memory.md), [Cue and Recall](./cue-recall.md) and [Harness² Lessons](./harness.md) describe the last three.

## Surfaces

The macOS Desktop app is a Rust GPUI application published as an Apple silicon release asset.[^product-dir]

The two Apple Silicon archives share one signed runtime. The opt-in prereleases 0.5.0-alpha.1 through 0.5.0-alpha.8 are for Apple Silicon only. Alpha.2 includes terminal navigation and fixes for reading long replies. Alpha.3 includes voice steering and scopes repeat approvals to the selected command or window. Alpha.4 adds private engineering review in Meetings. Subagents have no deadline unless one is set. Alpha.5 lets you load a skill directly from an MCP server and steer a background Mac window by voice. Alpha.6 adds finished-agent removal, feature outcomes and Recall detail. Learning remains opt-in. Alpha.7 adds direct child run controls, full-width Chat transcripts and recorded history reader fixes. Alpha.8 includes subscription media by default and omits the Discord voice helper from both archives. The web client shares the version without a site deployment.[^product-dir]

A change that affects Sessions, prompts, tools, permissions, subagents, skills, cache diagnostics, or transcript history must be proven through the CLI/TUI path.[^product-dir]

`ycoding remote enroll` enrolls the machine, and `ycoding remote connect` or `disconnect`, the TUI command palette toggle, or `ycoding api remote.set` changes the remote connection.[^product-dir]

Meetings supports host capture, a visible Google Meet participant and imports from a local YMinutes server. [Engineering review](./meeting-intelligence.md) compares finalized observations with selected project excerpts. Confirming a finding does not start implementation.[^product-dir][^readme] The `ycoding` executable has no `mcp serve` command, and `ycoding mcp` bridges a stdio MCP client to the runtime's local MCP endpoint.[^product-dir]

## Autonomy and Orchestration

YCoding keeps permissions, guardrails, and answers as independent categories, each `manual`, `approve_for_me` or `auto` (default Manual), alongside root-family execution mode (`sandboxed` default or `full_access`).[^product-dir]

Permissions Auto settles ask and explicit-decision requests once, while a Project coordinator deny, a configured deny, a permission-ceiling deny, and native spending still hold.[^product-dir]

A configured permission deny wins in every permission mode.[^readme]

A goal grants no permission or review authority.[^product-dir]

Subagents are durable background child Sessions that preserve explicit agent selection, bounded nesting, permission ceilings, and parent-child ownership.[^product-dir]

A YCoding Project has one Master, and each member Session is owned by the Master or by one of its subagents acting as a Supervisor.[^product-dir]

Project ownership uses recorded ownership, dependency waits, and task receipts, and there are no lease controls.[^product-dir]

The Master tracks one-time assignments, standing responsibilities and explicit recurring checks from chat. Members perform Board tasks; the Master checks results against the requested outcome. Follow-up needs the local runtime, not an open client.[^product-dir]

Answers Auto reconsiders live waits, not questions already deferred to Review.[^product-dir]

The [Usage view](./provider-usage.md) distinguishes activity and delivery from verified outcomes. Uncertain evidence does not justify a policy change. Recorded subscription media belongs to the originating Session; viewing results and retrying a local export do not start a new paid operation.[^product-dir]

## Compatibility and Provider Efficiency

YCoding supports only its current paths for sessions, configuration, plugins, clients, events, and the TUI, and changing stored data requires an explicit, tested migration.[^product-dir]

Provider integration optimizes cost and cache reuse without changing semantic behavior, and a cache optimization is incomplete if it lowers correctness or hides provider errors.[^product-dir]

## Conversational Voice

A Session can keep working during a Gemini Live or OpenAI Realtime conversation. Speech selection is independent of the coding model and cannot settle approvals.[^product-dir]

## Related Concepts

- [Session Execution and Autonomy](./session.md)
- [Session Guardrails](./session-guardrails.md)
- [Durable Background Subagents](./subagents.md)
- [Provider Usage Snapshots](./provider-usage.md)
- [Component Architecture and Ownership](./architecture.md)

[^product-dir]: repo:///docs/product-direction.md
[^readme]: repo:///README.md
[^migration]: repo:///docs/ycoding-migration.md
