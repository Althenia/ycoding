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
- id: fallback-doc
  resource: repo:///docs/runtime.md#model-fallback
- id: monitoring-spec
  resource: repo:///specs/operational-monitoring.md
generated:
  by: agent:ycoding
  at: '2027-01-02T02:41:22.932957+00:00'
verified: []
---


## Provider Request Lowering

The YCoding AI component owns provider request lowering, response normalization, cache controls, and usage.[^arch-doc]

For selectable agents, provider-independent composition guidance belongs to the stable system instructions. A `ycoding-ui` block remains ordinary assistant text; changing a local calculation does not call a model or issue a tool request.[^runtime-doc]

Every model call leaves the YCoding runner through one `services.executor.stream(request)` call per physical attempt.[^arch-doc]

A YCoding Step is one logical LLM request; safe retries without dispatched tools reuse its logical request ID, a tool-result continuation starts a new logical request, `x-should-retry: false` stops automatic retry immediately, and downstream agent routes (`claude-agent`, `antigravity-acp`) are never automatically replayed after streaming begins.[^runtime-doc]

The executor releases local calls only after successful provider settlement. Bad-reply recovery adds up to three additional logical Steps (four attempts total), not physical retries; the first two keep tools with a volatile problem-specific instruction and the third disables stored Responses continuation and local tool execution.[^runtime-doc][^efficiency-doc]

## Inference and Tool Execution by Route

The Meeting participant uses a separate key-authenticated OpenAI Live, OpenAI Realtime or Gemini Live connection without tools. The `gemini-4-live-translate` route cannot play translated audio to the room. Meeting analysis uses one bounded evidence input and optional guidance for inspected paths, without tools or provider continuation. Reading saved results does not trigger inference. An incomplete analysis response or ambiguous dispatch is not an invitation to replay the evidence. A pre-output refusal can still qualify for a bounded retry. Importing an existing YMinutes package does not retranscribe media. The private engineering Session uses normal authority for owner-requested work.[^arch-doc][^efficiency-doc]

OpenAI API-key requests use Responses with OpenAI performing inference and YCoding running tools, except provider-executed tool parts that the provider returns.[^arch-doc]

Codex HTTP supports strict JSON assessments in `text.format`. Codex WebSocket does not advertise that capability, so the decision service rejects the request before provider dispatch.[^config-doc][^runtime-doc]

OpenAI ChatGPT OAuth requests use the Codex backend, where OpenAI performs inference and YCoding runs tools.[^arch-doc]

Grok uses native device OAuth with the public xAI client shared with OpenCode. YCoding identifies itself and checks the selected subscription grant. xAI controls authorization. A model listing supplies names, explicit capabilities and reported limits, not billing authorization. The stateless Responses adapter projects outgoing function-tool parameter schemas for xAI compatibility while keeping canonical definitions and local validation authoritative, and supports one pre-send WebSocket-to-SSE fallback with no automatic model switching or stream replay.[^runtime-doc][^config-doc]

`model.list` reports reasoning variants for each connected Grok profile. `grok-4.7`, `grok-4.6`, `grok-4.5` and `grok-4.20-multi-agent` offer `low`, `medium`, `high` and `xhigh`. `grok-4.3` also accepts `none`. An explicit selection sets `reasoning.effort`; omission leaves the choice to xAI.[^config-doc][^efficiency-doc]

Anthropic API-key requests use Messages with Anthropic performing inference and YCoding running tools, except Anthropic server tools such as `web_search`, which run at the provider.[^arch-doc][^acp-contract]

A managed Claude Code account on the native Anthropic route uses Messages over HTTP. Anthropic performs inference and YCoding runs tools.[^arch-doc][^acp-contract] The direct route defaults to Claude Code 2.1.358 and selects per-turn controls and mid-conversation tool changes separately for each normalized model ID.[^config-doc][^efficiency-doc] Foreign provider tool history unknown to Anthropic is replayed as assistant text, not as executable tool blocks.[^efficiency-doc]

A managed Claude Code account whose model carries the package `@ycoding-ai/ai/providers/claude-agent` uses `claude-agent-acp`: Claude Code runs its inner loop in an isolated workspace with native tools disabled, the provider is suspended on each call, and YCoding runs the tools through the private `ycoding` MCP bridge.[^arch-doc]

YCoding starts `claude-agent-acp` and `claude` from `PATH` on macOS and Linux only, and its ACP client answers a Claude Code permission request with `allow_once` only for a call on the `ycoding` server that is on the YCoding Session's authorized tool list and with `reject_once` for any other call.[^acp-contract]

Antigravity uses only ACP. The official `agy` CLI runs its inner loop in a fresh empty mode-`0700` isolated temporary workspace with `--include-default-customizations=false` and native tools denied in session settings. It pauses on each YCoding MCP tool call while YCoding runs the tools through the private `ycoding` MCP bridge.[^arch-doc][^acp-contract]

The settings that YCoding passes to `agy` set `agentMode` to `""`, `toolPermission` to `"strict"`, and `allowNonWorkspaceAccess` to `false`, deny `read_file(*)`, `write_file(*)`, `command(*)`, `unsandboxed(*)`, `read_url(*)`, `execute_url(*)`, `download_url(*)`, and `subagent(*)`, and ask on `mcp(*)` (text-only steps also deny `mcp(*)`).[^acp-contract]

YCoding's ACP client answers `session/request_permission` with `allow_once` only for a well-formed call on the bridged `ycoding` MCP server matching one tool on the step's advertised YCoding list (or `list_resources` / `read_resource` on that bridged `ycoding` server while tools are advertised), and with `reject_once` / `reject_always` for every native tool, non-bridged MCP server, unmatched call, or request when no YCoding tools are advertised.[^acp-contract][^acp-lang]

Every authorized bridge invocation executes through YCoding's permissions, guardrails, Location, and durable transcript. Antigravity ACP eagerly registers only the private YCoding bridge and directs the agent to use each tool’s declared direct name and argument schema rather than the generic dispatcher. YCoding records a reported failure before an approved call reaches the bridge without dispatching it. A terminal prompt error closes open output blocks without reporting success or replaying settled calls.[^runtime-doc][^acp-lang] A standalone provider notice for HTTP 400 invalid argument or 404 missing resource settles as an invalid request, even when ACP returns a normal end-of-turn marker.[^acp-contract][^acp-lang] A verification notice fails authentication without retry and directs the owner to the provider’s official sign-in flow.[^acp-contract][^acp-lang]

Antigravity ACP inference and capacity probes use a native provider launch without a shell sandbox escalation request or path grant. Session connections retain configured `shell` permissions, ceilings and guardrails. Project coordinator restrictions on tool commands do not classify a native Antigravity launch as a tool call. Shell escalation rules apply to commands run through `shell`, including `agy`, not to native provider launches.[^acp-contract][^config-doc]

YCoding refuses the Antigravity ACP route for a standalone Session and never applies a paid API-key model fallback to a subscription primary selection (Antigravity, Claude Code OAuth/ACP, Grok OAuth, or OpenAI Codex OAuth).[^arch-doc][^runtime-doc]

`model.list` includes eligible `antigravity` models from the CLI with package `antigravity-acp`. A row with variants and `enabled: false` requires an explicit variant. Legacy OAuth profiles neither suppress discovery nor authorize execution.[^config-doc][^runtime-doc]

Antigravity ACP reports usage per prompt, and its compaction pressure comes from the live ACP conversation only: a continued conversation uses its last reported context `used` (zero included) plus history it has not yet received, capped by the smaller of the effective and reported window; a fresh conversation budgets the bootstrap payload actually sent; samples recorded by other providers, routes or earlier conversations never decide it. It never substitutes prompt token totals for context occupancy (unsampled multi-turn steps keep `context.total` at zero and evaluate tiered pricing against per-request `contextUsed` or the base tier). The CLI route prices reported tokens only at the selected model's exact catalog rates when required billable input and output counts are present, and the estimates are separate from subscription charges.[^runtime-doc][^efficiency-doc]

Claude Code ACP merges cache-write time-to-live buckets per message before summing them across the Step. The estimate applies the one-hour rate to that bucket without counting its tokens twice.[^efficiency-doc]

On every route except the ACP routes, YCoding dispatches every tool other than provider-executed parts and mediates permissions and guardrails.[^arch-doc]
On every route YCoding owns request assembly, Session history, the tool registry, permissions, guardrails and the durable record, and on the ACP routes the downstream agent also owns its inner loop.[^arch-doc]

When an ACP tool receiver ends, a YCoding tool-result continuation can open a fresh provider Session from retained history and recorded outcomes. Antigravity fits the current request first, then a validated checkpoint or earliest retained user request, then recent history.[^runtime-doc][^acp-contract]

ACP can prompt again when the latest current user input is followed only by unanswered assistant output, such as reasoning or a provider-run tool result. It refuses a request that was already answered or superseded by a newer input. Restored skills, Recall, and observations remain context even when encoded in the user role. A selected compaction checkpoint can represent a pruned current input during recovery.[^acp-contract][^acp-lang]

## Stable Prefix and Namespace

The baseline prompt-cache namespace derives from project and Location identity, provider, catalog model, account identity, policy revision and optional compaction scope. Permission checks still apply. The system and tool digests are independent of the key. Neither key equality nor an equal input prefix proves provider reuse.[^efficiency-doc]

The baseline namespace excludes the YCoding Session ID, context revision, ordinary history, variant, and route ID.[^efficiency-doc]

CodeMode keeps one fixed provider-visible `execute` definition, so a tool catalog change does not rewrite that schema.[^efficiency-doc]

YCoding appends changed running-shell observations without rewriting the earlier model input or starting a new Codex HTTP turn.[^efficiency-doc]

The runner assembles eligible Project context from the current role and linked work and rechecks the full scoped revision fence before each provider attempt, including retries. The 32 KiB budget counts escaped UTF-8 bytes including headers: valid overflow does not fail dispatch, keeping whole role-scoped entries with discoverable omissions while leaving full records unaffected. Temporary notes use remaining space only. No tool rights are invented: `project continuity` leaves a receipt and `work` remains Master-only. Sent Project blocks are kept and stay in place while the scope that allowed them still covers them; changes are appended, and lost authority discards them.[^efficiency-doc]

## Anthropic and OpenAI Caching

Adaptive Anthropic TTL requests one hour for eligible root Session steps and five minutes for children and compaction helpers. Title and goal requests omit generated markers. These settings do not establish actual cache writes or charges.[^efficiency-doc]

Ordinary direct OpenAI Responses requests on GPT-5.6 and later request hybrid caching under `prompt_cache.openai_mode: "auto"`, unless a volatile suffix selects explicit mode.[^config-doc]

ChatGPT Codex requests are key-only for every model and emit no `prompt_cache_breakpoint`, `prompt_cache_options`, or `prompt_cache_retention` field.[^config-doc]

Direct OpenAI Responses sends `store: true` in stored mode. A response ID covers only the matched prefix, including the items’ identities and metadata. Send the remaining inputs in order, including volatile updates and tool results. A stored WebSocket cannot replace that ID or restore a rejected continuation.[^efficiency-doc]

Stateless mode sends `store: false` and disables durable response-ID continuation. A validated follow-up on the same socket may reuse a process-local anchor. On direct HTTP and WebSocket routes, a custom body cannot change `store` or insert, replace or clear `previous_response_id`. Provider and model defaults cannot choose an ID or truncate input.[^efficiency-doc][^config-doc]

## Diagnostics and Telemetry

Local and remote catalogs attach typed speed metadata to derived entries. Clients group those routes under the base model name, while model selections and diagnostics retain the exact catalog route.[^runtime-doc]

Provider integration measures logical requests separately from physical transport attempts and reports raw provider tokens and catalog or provider cost estimates.[^efficiency-doc]

The public diagnostics response exposes only an eight-character prefix of the prompt-cache namespace.[^efficiency-doc]

On the two ACP routes the downstream agent builds its own inference requests, so YCoding places no cache controls and sees only the usage the agent reports.[^efficiency-doc]

The TUI shows separate cache read and write counts from the selected Session's latest provider Step, not totals from older requests or subagents. Missing readings remain unreported; an explicitly reported zero stays visible. Read and write coverage are independent across attempts. A partial price cannot establish a complete Step cost.[^runtime-doc]

A cache optimization is incomplete if it lowers correctness or hides provider errors.[^product-dir]

Provider usage diagnostics must not block model execution or expose credentials.[^product-dir]

Operational `model_fallback` counts a committed reroute incident, not a skipped candidate or proof that the replacement answered. Machine-wide prepared provider rows use existing request observations without returning provider or request identifiers; latency and throughput carry their own sample counts. These operational counts do not change routing or replace Session request diagnostics.[^fallback-doc][^monitoring-spec]

The default `subscription-media` feature exposes generation tools. Image dispatch distinguishes `chatgpt-images` and `antigravity-acp-images`. The downstream CLI can perform its own inference. With a compatible extension, Flow records at most one provider request per submitted job; an original can still fail local import after remote completion. An attempt count is not a charge.[^efficiency-doc]

## Conversational Voice

Gemini Live and OpenAI Realtime handle speech separately from a coding model. Neither executes tools. Reported speech counters use the `voice` agent and route rather than Step usage; a failed connection does not fall back or replay. A named API-key profile for the provider is optional, resolved exactly and never changes the active profile or coding model; opt-in Desktop Live Control speech uses the same route as output-only summary speech.[^runtime-doc][^config-doc] Before opening the microphone or provider stream on any start, including a fresh start after connection loss, the client sends a `VoiceStart` route check (`check: true`, fresh epoch) that resolves the named API-key profile without contacting the provider, refuses unavailable routes with a typed `VoiceError`, and requires Ready followed by a clean End to open capture; a reconnect never starts capture by itself.[^runtime-doc][^config-doc]

## Related Concepts

- [Component Architecture and Ownership](./architecture.md)
- [Session Execution and Autonomy](./session.md)
- [Session Guardrails](./session-guardrails.md)
- [Configuration Surfaces](./configuration.md)
- [Provider Usage Snapshots](./provider-usage.md)

Direct OpenAI Responses support GPT-6.3 Astra fixed effort and Fast, not Ultrafast. GPT-6.3 Astra also offers the `persistent` variant, sent as reasoning effort `disabled` with developer text and a renewed 24-hour deadline; only an explicit selection uses it. Effective project and organization scope separates continuation state; API scope is not a Codex OAuth setting. Explicit hard spend ceilings exclude same-profile fallback.[^config-doc][^fallback-doc]

Direct API estimates use the reported OpenAI tier and the effective Gemini 4 cache-write schedule, not subscription charges. Bounded machine cohorts separate API and subscription routes and indicate Recall and Harness² context without identifiers.[^efficiency-doc][^monitoring-spec]

A supported direct Anthropic Messages API-key request can continue while a background shell runs. A late result uses the same tool-use ID; a missing job is not restarted. MCP connections reject replacement accounts, unlike token rotation on the original account.[^runtime-doc]

Antigravity ACP gates audio and embedded video or PDF on negotiation and CLI compatibility. Text-only sessions omit private relay registration and eager metadata. Known affected CLI versions cannot receive the relay credential.[^acp-contract][^acp-lang]

[^arch-doc]: repo:///docs/architecture.md
[^runtime-doc]: repo:///docs/runtime.md
[^efficiency-doc]: repo:///docs/provider-efficiency.md
[^config-doc]: repo:///docs/configuration.md
[^acp-contract]: repo:///docs/acp-agent-backends-plan.md
[^acp-lang]: repo:///apps/core/src/resources/acp/language.rs
[^product-dir]: repo:///docs/product-direction.md
[^fallback-doc]: repo:///docs/runtime.md#model-fallback
[^monitoring-spec]: repo:///specs/operational-monitoring.md
