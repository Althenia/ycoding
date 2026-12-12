---
type: Architecture
title: Provider Integration and Cache
description: Provider integration assigns inference and tool execution per route,
  makes one provider stream call per physical attempt, and optimizes cache reuse without
  changing semantic behavior.
tags:
- provider-routes
- prompt-cache
- tool-execution
- acp-routes
- cache-telemetry
sources:
- id: runtime-doc
  resource: repo:///docs/runtime.md
- id: arch-doc
  resource: repo:///docs/architecture.md
- id: efficiency-doc
  resource: repo:///docs/provider-efficiency.md
- id: config-doc
  resource: repo:///docs/configuration.md
- id: product-dir
  resource: repo:///docs/product-direction.md
- id: acp-contract
  resource: repo:///docs/acp-agent-backends-plan.md
- id: acp-lang
  resource: repo:///apps/core/src/resources/acp/language.rs
generated:
  by: ycoding/0.14.0
  at: '2026-12-05T09:06:45Z'
verified: []
---

## Provider Request Lowering

The YCoding AI component owns provider request lowering, response normalization, cache controls, and usage.[^arch-doc]

Every model call leaves the YCoding runner through one `services.executor.stream(request)` call per physical attempt.[^arch-doc]

A YCoding Step is one logical LLM request; safe retries without dispatched tools reuse its logical request ID, a tool-result continuation starts a new logical request, `x-should-retry: false` stops automatic retry immediately, and downstream agent routes (`claude-agent`, `antigravity-acp`, `antigravity-headless`) are never automatically replayed after streaming begins.[^runtime-doc]

## Inference and Tool Execution by Route

OpenAI API-key requests use Responses with OpenAI performing inference and YCoding running tools, except provider-executed tool parts that the provider returns.[^arch-doc]

OpenAI ChatGPT OAuth requests use the Codex backend, where OpenAI performs inference and YCoding runs tools.[^arch-doc]

Anthropic API-key requests use Messages with Anthropic performing inference and YCoding running tools, except Anthropic server tools such as `web_search`, which run at the provider.[^arch-doc][^acp-contract]

A managed Claude Code account whose model carries a native Anthropic model package uses Anthropic Messages over HTTP with the Claude Code request identity, where Anthropic performs inference and YCoding runs tools.[^arch-doc][^acp-contract]

A managed Claude Code account whose model carries the package `@ycoding-ai/ai/providers/claude-agent` uses `claude-agent-acp`: Claude Code runs its inner loop in an isolated workspace with native tools disabled, the provider is suspended on each call, and YCoding runs the tools through the private `ycoding` MCP bridge.[^arch-doc]

YCoding starts `claude-agent-acp` and `claude` from `PATH` on macOS and Linux only, and its ACP client answers a Claude Code permission request with `allow_once` only for a call on the `ycoding` server that is on the YCoding Session's authorized tool list and with `reject_once` for any other call.[^acp-contract]

Antigravity over ACP is the default Antigravity route, and `agy` runs its inner loop and its own native tools in the working directory of the YCoding Session, or in an isolated temporary directory when no working directory exists.[^arch-doc][^acp-contract]

On that route, calls through the `ycoding` MCP bridge run in YCoding, while the file, command, URL, subagent, and other-MCP tools of `agy` run in the `agy` process.[^arch-doc]

The settings that YCoding passes to `agy` allow its native tools without asking and ask only for `mcp(ycoding/*)` and `mcp(ycoding*/*)`, and each ask reaches YCoding as an ACP `session/request_permission`.[^acp-contract]

YCoding's ACP client answers that request with `allow_once` for a call to a tool on the step's advertised YCoding list or to an MCP server other than the bridged `ycoding` server, and with `reject_once` when the step advertises no YCoding tools or a bridged call does not match the list.[^acp-contract][^acp-lang]

YCoding approves and records only the bridged Antigravity calls, so the native file, shell, URL, download and subagent actions of `agy` and its calls to MCP servers other than the bridged `ycoding` server bypass YCoding permissions and guardrails, open no YCoding review, and leave no YCoding tool record.[^arch-doc][^acp-contract]

The YCoding transcript shows the text and reasoning that `agy` reports and not the native actions behind them, because YCoding ignores ACP updates other than message and thought chunks and usage.[^acp-contract]

YCoding refuses the Antigravity ACP route for a standalone Session, asks the `sandbox_escalation` permission once per turn for the resolved `agy` executable while the Session family's execution mode is `sandboxed`, and never applies a paid API-key model fallback to a subscription primary selection (Antigravity, Claude Code OAuth/ACP, or OpenAI Codex OAuth).[^arch-doc]

Antigravity with `providers.antigravity.route` set to `oauth` sends Google Interactions requests (`antigravity-interactions`, reported under `gemini-prefix-cache`), where Google performs inference while YCoding runs tools, approves them, and writes the record.[^arch-doc][^acp-contract]

Antigravity headless runs `agy` in streaming-JSON print mode inside an isolated mode-`0700` workspace and isolated `HOME` (symlinking only `.gemini/antigravity-cli`), denies every native `agy` action, and bridges the permission-filtered YCoding toolset through the private `ycoding` MCP `2026-07-28` relay (`allow: ["mcp(ycoding/*)"]`, or denying `mcp(*)` too on text-only turns); YCoding gates process launch, mediates every bridged tool call through YCoding permissions, guardrails, and durable transcripts, and ignores native `agy` tool step updates.[^arch-doc][^runtime-doc]

Antigravity ACP reports usage per prompt, while headless reports cumulative usage that YCoding converts into increments across turns and resumes. Neither substitutes prompt token totals for context occupancy (unsampled multi-turn steps keep `context.total` at zero and evaluate tiered pricing against per-request `contextUsed` or the base tier). The CLI routes price reported tokens only at the selected model's exact catalog rates when required billable input and output counts are present, and the estimates are separate from subscription charges.[^runtime-doc][^efficiency-doc]

Claude Code ACP merges cache-write time-to-live buckets per message before summing them across the Step. The estimate applies the one-hour rate to that bucket without counting its tokens twice.[^efficiency-doc]

On every route except the ACP and Antigravity headless routes, YCoding dispatches every tool other than provider-executed parts and mediates permissions and guardrails.[^arch-doc]
On every route YCoding owns request assembly, Session history, the tool registry, permissions, guardrails and the durable record, and on the ACP and Antigravity headless routes the downstream agent also owns its inner loop.[^arch-doc]

## Stable Prefix and Namespace

The prompt-cache namespace derives from project and Location identity, provider, catalog model, and account identity, cache-policy revision, effective permission rules, hooked system content, and provider-visible tool definitions.[^efficiency-doc]

The baseline namespace excludes the YCoding Session ID, context revision, ordinary history, variant, and route ID.[^efficiency-doc]

CodeMode keeps one fixed provider-visible `execute` definition, so a tool catalog change does not rewrite that schema.[^efficiency-doc]

## Anthropic and OpenAI Caching

Adaptive Anthropic TTL depends only on the request source: a root Session step uses one hour, while child Session steps and title, goal, and compaction helper requests use five minutes.[^efficiency-doc]

Direct OpenAI Responses requests on GPT-5.6 and later use hybrid caching under `prompt_cache.openai_mode: "auto"`.[^config-doc]

ChatGPT Codex requests are key-only for every model and emit no `prompt_cache_breakpoint`, `prompt_cache_options`, or `prompt_cache_retention` field.[^config-doc]

With `openai_responses_state` set to `stored`, direct OpenAI Responses requests send `store: true`, while `stateless` sends `store: false` and replays durable opaque state instead of response-ID continuation.[^efficiency-doc]

## Diagnostics and Telemetry

Provider integration measures logical requests separately from physical transport attempts and reports raw provider tokens and catalog or provider cost estimates.[^efficiency-doc]

The public diagnostics response exposes only an eight-character prefix of the prompt-cache namespace.[^efficiency-doc]

On the two ACP routes the downstream agent builds its own inference requests, so YCoding places no cache controls and sees only the usage the agent reports.[^efficiency-doc]

Missing provider cache fields remain unreported, and the TUI Context rail shows `unreported` for a missing cache reading instead of zero.[^runtime-doc]

A cache optimization is incomplete if it lowers correctness or hides provider errors.[^product-dir]

Provider usage diagnostics must not block model execution or expose credentials.[^product-dir]

## Related Concepts

- [Component Architecture and Ownership](./architecture.md)
- [Session Execution and Autonomy](./session.md)
- [Session Guardrails](./session-guardrails.md)
- [Configuration Surfaces](./configuration.md)
- [Provider Usage Snapshots](./provider-usage.md)

[^arch-doc]: repo:///docs/architecture.md
[^runtime-doc]: repo:///docs/runtime.md
[^acp-contract]: repo:///docs/acp-agent-backends-plan.md
[^acp-lang]: repo:///apps/core/src/resources/acp/language.rs
[^efficiency-doc]: repo:///docs/provider-efficiency.md
[^config-doc]: repo:///docs/configuration.md
[^product-dir]: repo:///docs/product-direction.md
