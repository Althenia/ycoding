---
type: Interface
title: Provider Usage Snapshots
description: Provider usage is a read-only, best-effort Location-scoped service that
  normalizes quota and usage snapshots for clients that call the v5 operations providerUsage.list
  and providerUsage.get.
tags:
- provider-usage
- quota-snapshots
- usage-diagnostics
- provider-quota
sources:
- id: guardrail-ops
  resource: repo:///docs/guardrails-and-provider-usage.md
- id: spec-v2
  resource: repo:///specs/provider-usage.md
- id: runtime-doc
  resource: repo:///docs/runtime.md
- id: refresh-source
  resource: repo:///apps/core/src/resources/model/quota/service.rs
- id: monitoring-spec
  resource: repo:///specs/operational-monitoring.md
generated:
  by: agent:ycoding
  at: '2027-01-01T12:02:31+00:00'
verified: []
---


## Operations

Provider usage is a read-only Location-scoped service that normalizes quota, credit, and usage information from several provider-owned sources.[^spec-v2]

Clients read provider usage through the v5 operations `providerUsage.list` and `providerUsage.get`, which take the provider ID for a single read.[^guardrail-ops]

Both operations accept the query field `refresh: true` and an optional Location, and they return normalized snapshots only; standard reads without `refresh: true` serve the prepared publication without initiating provider refreshes.[^guardrail-ops]

A provider authentication or refresh failure appears in that provider's snapshot status instead of discarding other providers or failing coding Sessions.[^guardrail-ops]

## Snapshot Contract

A YCoding snapshot carries a provider ID and safe display label, availability status, source and stability classification, update time, zero or more named windows, and an optional safe diagnostic message.[^spec-v2]

A snapshot bound to a named credential profile carries that safe profile name, including a provider with a single stored profile, and email-shaped labels are withheld.[^spec-v2]

Status values are available, stale, unsupported, unauthorized, and error.[^spec-v2]

A failed refresh retains the last valid snapshot as stale, and a provider usage failure never blocks Session startup or model execution.[^runtime-doc]

Unknown window values are omitted from a snapshot, and consumers render them as Not reported instead of zero.[^spec-v2]

## Listing and Profiles

`providerUsage.list` enumerates each available configured provider in the current Location's catalog, including connected providers that no Session selected, and it honors disabled providers and provider policy.[^spec-v2]

A provider with a quota adapter and several stored credential profiles returns one snapshot per profile, and any other provider returns one snapshot for its active profile.[^spec-v2]

A provider without a supported quota path or usable credential returns an explicit unsupported snapshot, and results are ordered by provider ID, then profile name.[^spec-v2]

Provider refreshes run independently with concurrency bounded to four, so one failed provider does not discard successful snapshots.[^guardrail-ops]

`providerUsage.get` returns the active profile's snapshot, not the profile bound to a Session.[^guardrail-ops]

## Sources and Stability

The source and stability pairs are `provider_api` as stable, `local_client_rpc` as client contract, `response_headers` and `response_stream` as observed, `provider_internal_api` as best effort, and `local_session` as source-dependent.[^spec-v2]

A newer response observation takes precedence over overlapping API windows, and only recognized quota fields are observed.[^spec-v2]

When Location policy permits Antigravity, the refresh worker reads quota by running the signed-in official CLI as `agy usage --json`. Legacy OAuth profiles do not affect the lookup. Prepared reads never start the CLI. The result is one unbound Antigravity snapshot with source `local_client_rpc`.[^spec-v2][^guardrail-ops]

Successful snapshots are cached by provider and credential identity, and no cache key contains a credential secret. After restart, recovery on an API error requires the same Location, provider and account generation and retains the last success time.[^refresh-source][^spec-v2]

Published quota snapshots (`provider_quota_snapshot`) and available window samples (`provider_quota_sample`, excluding `local_spend`, `unsupported`, and email-shaped profiles) are persisted in redb and staged into the DuckDB analytics mirror; startup hydrates the trailing one-hour forecast window (bounded to 2048 recent samples), the worker checks loaded Locations without requiring an open dashboard and uses `provider_usage.refresh_interval_seconds` (default 300) for provider inquiries, and expired samples are pruned under `analytics_retention.usage_days`.[^spec-v2][^runtime-doc]

Credentials, credential IDs, account emails, key fragments, OAuth tokens, and raw provider response bodies are not returned through Protocol or rendered in the Usage screen.[^guardrail-ops]

The machine monitoring row `provider_quota_refresh` samples worker outcomes when a refresh returns an available snapshot, times out, or fails. It is separate from quota balances and does not identify an account or provider. A standard prepared quota read starts no refresh; a missing refresh sample says nothing about the account's balance.[^refresh-source][^monitoring-spec][^guardrail-ops]

## Features and Learning

The optional `features` report matches the ready dashboard’s `revision` and `asOf`. A stale or absent report is not zero activity. Its 64-row limit includes Learning. Truncation marks coverage partial. Retained tool totals precede their action subsets, including settled nested calls; adding both would double-count work.[^spec-v2][^runtime-doc]

Recall and Harness² can contribute to the same attempt. Usage separates requests, physical attempts and measured exposure. An assignment, a successful tool call and a confirmed benefit are different observations.[^runtime-doc]

## Terminal Presentation

After an upgrade, Usage waits for the runtime to validate or rebuild prepared totals. Returning to a version before 0.5.0-alpha.1 requires the previous binaries and a matching pre-upgrade backup.[^runtime-doc]

The Usage screen renders one section per available configured provider, with one section per stored profile for a multi-profile provider, and it never combines account-level percentages.[^guardrail-ops]

A long-lived Web Usage scope evicts inactive reports in least-recently-used order above 32 entries or 2 MiB of serialized data. Selected reports, pending reads and the last visible breakdown stay available during changes. A breakdown sort does not cancel a quota retry.[^runtime-doc]

In Desktop’s Hourly report, the busiest hour comes from the full period rather than the visible bars. Monthly lists up to 200 provider counts. A missing comparison keeps the current chart visible without claiming zero requests.[^runtime-doc]

The footer usage action of a YCoding Session and `<leader>Shift+U` open the Usage screen.[^guardrail-ops]

Percentage windows render ten-cell progress bars with warning styling from 70 to 89 percent and error styling at 90 percent or above.[^guardrail-ops]

The quota view hides unsupported snapshots, while unauthorized and failed providers remain visible with their status and safe message.[^guardrail-ops]

`usageReportedRequests` counts logical requests with recorded non-cached input and output counters. Reported zero is evidence; missing or legacy counters do not establish zero consumption or qualify a request for new catalog pricing. Grouping by source separates the four Harness helper purposes from ordinary Steps.[^spec-v2]

Displayed report costs are estimates and not provider bills, and missing prices remain unreported; a partial cost shows its known subtotal qualified `incomplete`, `$0.00 · incomplete` when nothing is priced, never a bare `$0.00`.[^spec-v2][^guardrail-ops]

`cacheReadReported` and `cacheWriteReported` each require that counter on every contributing attempt. Explicit zero counts. A positive partial subtotal remains visible as a lower bound, even if there is no complete token report. A rate needs `cacheReportedInput` for the same requests as the read count. A matched subset gives an incomplete rate; an unpaired positive read or unknown denominator gives none. After conversion or an older writer’s cursor change, Usage rebuilds the matched totals from retained requests before publishing a rate.[^spec-v2][^runtime-doc]

Report rows and totals count requests with provider-reported input and output counters, including zero. Older records without that evidence remain unknown and cannot be newly catalog-priced, but existing recorded estimates remain historical data.[^spec-v2][^runtime-doc]

Every usage summary and report names what it aggregates in `scope` (`session`, `family`, `subtree` or `backend`); a Session read covers its own requests by default, and the recursive family or subtree total is an explicit selection, and the terminal labels cumulative cost and cache totals with that scope while latest-Step cache values carry a separate `Step` label.[^spec-v2][^runtime-doc]

Usage publication stages prompt and task costs per Session subtree and prompt anchor, and `session.promptCosts` and `session.taskCosts` serve those entries from the current or last good revision by keyed lookup, returning `unavailable` with the preparation state until a publication covers the requested Session.[^runtime-doc]

An unavailable Session summary or task cost is not evidence of zero spend. When preparation has failed, that cause takes precedence over consumer lag until a usable publication is available.[^spec-v2]

A published Usage revision stays current only while its source tables are unchanged, and admission receipts are among them because prompt attribution resolves through them and receipt backfill or re-admission after a revert can change the attribution of retained requests; event, message and credential writes do not invalidate it.[^runtime-doc]

Ordinary Usage lookups do not prepare reports: the publisher registers the backend summary and standard reports, each publication that replaces the revision queues refreshes for retained Session-scoped and custom presentations while reads serve the last good revision, and a custom presentation is prepared only on an explicit request, which `session.usage`, `session.usageReport`, and `usage.report` issue only when no presentation exists for their scope and input, and which `usage.dashboard` issues with `refresh: true`. A dashboard read, including explicit refresh, can return its ready summary with missing or failed optional report sections omitted. The terminal can display provider windows while accounting is preparing or unavailable. It keeps recorded consumption tied to the matching accounting revision. Explicit report demand survives a cold or changing publication. A ready dashboard can queue a cold Location for background quota preparation even on a lookup. Refresh does not force a provider fetch. After an unknown outcome, the Web client waits at most one second for recovery before one lookup without Refresh, within the 30-second dashboard deadline. When a preparing section settles at a new accounting revision, the Web client also reads the selected ready reports omitted from that request at the older revision, without requesting preparation.[^runtime-doc]

## Related Concepts

- [Provider Integration and Cache](./provider-integration.md)
- [Session Execution and Autonomy](./session.md)
- [Component Architecture and Ownership](./architecture.md)

The optional Codex app-server command comes only from trusted global startup configuration. Its quota is not a stored account balance. Repeated by-ID and default windows are merged, and a reported duration takes precedence over a presumed quota period.[^spec-v2][^guardrail-ops]

Machine monitoring reports observed subscription pressure independently of per-request token estimates, without profile or account labels.[^monitoring-spec]

[^spec-v2]: repo:///specs/provider-usage.md
[^guardrail-ops]: repo:///docs/guardrails-and-provider-usage.md
[^runtime-doc]: repo:///docs/runtime.md
[^refresh-source]: repo:///apps/core/src/resources/model/quota/service.rs
[^monitoring-spec]: repo:///specs/operational-monitoring.md
