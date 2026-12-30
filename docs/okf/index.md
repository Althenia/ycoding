---
okf_version: "0.3"
title: YCoding engineering knowledge
description: Linked concepts that summarize the YCoding engineering documentation, each with its source pages.
---

# Architecture

* [Component Architecture and Ownership](architecture.md) - YCoding runs one authoritative Rust runtime that owns Sessions, storage, tools and decisions, with presentation-only clients that reach it through the v5 protocol.
* [Cue and Recall](cue-recall.md) - Cue and Recall selects skills and repository memories for a request from runtime cues, retrieves them with exact, BM25 and local BGE-small vector ranking, injects or abstains, and records a receipt that clients render.
* [Harness² Lessons](harness.md) - YCoding Harness² saves at most one lesson after a run that contains an observed contrast, offers active lessons for the same failure or path, measures them against withheld matches, and grants no tool access.
* [Language Servers](language-servers.md) - YCoding starts language servers lazily per Location and workspace root, serves them through the permission-checked lsp tool, and appends new diagnostics to write, edit and patch results.
* [Provider Integration and Cache](provider-integration.md) - Provider integration assigns inference and tool execution per route, makes one provider stream call per physical attempt, and optimizes cache reuse without changing semantic behavior.
* [Repository Memory and OKF](memory.md) - YCoding memory stores durable knowledge as OKF v0.3 Markdown concepts per repository and in a shared knowledge bundle, written only through explicit authorized actions and recalled automatically from the repository scope alone.

# Decision

* [Terminal-First Product Direction](product-direction.md) - YCoding is a standalone terminal-first coding agent: one authoritative local runtime serves the terminal, Desktop, and web clients with durable execution, explicit autonomy, and background orchestration.

# Interface

* [Provider Usage Snapshots](provider-usage.md) - Provider usage is a read-only, best-effort Location-scoped service that normalizes quota and usage snapshots for clients that call the v5 operations providerUsage.list and providerUsage.get.
* [Repository Resources and Discovery](repository-resources.md) - YCoding discovers agents, commands, skills, instructions, references and guardrail rule files from global and upward .ycoding directories with ordered overrides and loads plugins only from native kinds.
* [Session Operations and Durable Events](session-protocol.md) - YCoding clients drive Sessions through named v5 operations and observe them through durable events, live-only items, snapshots with watermarks and paged event logs.

# Repository Preference

* [Coding Conventions and Repository Standards](repository-preference.md) - Project-wide conventions for Rust and TypeScript style, required checks, branches and commits that the YCoding repository's tracked instructions and lint configuration establish.

# Runbook

* [Configuration Surfaces](configuration.md) - YCoding has three independent configuration surfaces for runtime behavior, terminal presentation and managed-service identity, with explicit precedence, fail-closed recovery and a fixed command set.

# Workflow

* [Durable Background Subagents](subagents.md) - YCoding subagents are managed child Sessions that run in the background under an inherited deny ceiling, with durable notifications and restart recovery by the managed service.
* [Engineering Meetings](meeting-intelligence.md) - Review finalized meeting evidence against selected project revisions, correct observations and hand confirmed work to a private Session.
* [Session Execution and Autonomy](session.md) - A YCoding Session admits prompts durably before execution, drains one at a time in the runtime process, and applies independent autonomy modes to permissions, guardrails and answers.
* [Session Guardrails](session-guardrails.md) - YCoding Session guardrails review or deny high-impact actions for a whole root Session family, as a layer separate from agent permissions.
