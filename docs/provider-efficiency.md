# Provider efficiency

This document describes the YCoding provider-efficiency contract: request amplification, prompt caching, OpenAI Responses state, diagnostics, privacy boundaries, and reproducible verification. Provider-side Responses compaction, local selective compaction, and prompt caching are separate mechanisms.

## Goals

YCoding reduces provider usage without changing the logical agent result by:

- avoiding model calls for work that can be performed locally;
- keeping provider-visible tools and system prefixes stable;
- applying provider-native prompt-cache controls only where the route and model support them;
- reusing compatible stored OpenAI Responses state through durable, fingerprinted Session continuation;
- measuring logical requests separately from physical transport attempts;
- reporting raw provider tokens and catalog/provider cost estimates, with unpriced requests contributing $0.

Adaptive Anthropic TTL is chosen from the request source alone and needs no runtime or durable state. Stored Responses continuation and opaque stateless replay state are durable but are never authoritative Session transcript content.

For requests on the same model and instruction epoch, the runner preserves the ordered logical input prefix across tool results, promoted input, instruction updates, and text-only recovery. Stateless Responses sends the full input. Stored Responses continuation sends only the delta tied to the previous response ID; the logical input includes the prior request and response. Anthropic cache breakpoints roll across content blocks, so compare message content without `cache_control` metadata. Native Anthropic text-only requests retain tool definitions and set `tool_choice` to `none`; changing that choice causes the provider to re-process the messages tier. Bedrock Converse text-only requests omit tool definitions because its tool choice has no `none` value. The focused wire checks run with `cargo test --offline --locked -p ycoding-core --test prompt_prefix_stability` from `rust/`.

Recovery for answerless and unfinished endings is a bounded correctness path, not an efficiency retry. A valid settled silent response, or an unsettled response without a completed local tool call, may create one additional text-only logical `step` request per promoted input. That request omits trailing assistant messages that carry no tool call and either failed or have no non-whitespace text, so partial output is not resent as an assistant turn, and an ending that stays answerless after it adds no further request. A text-only recovery request sends canonical durable history as a full request with tool execution disabled and no stored Responses continuation. Routes that retain disabled tool definitions send the same Session-decorated definitions as ordinary steps; other routes omit them. Changes in history or provider state can still invalidate the cache. It never counts as a physical retry or `fallback`.

An empty `stop` after recovery is a silent reply. Whitespace-only text or reasoning is retained in the transcript and settled as incomplete, without another recovery request.

Responses completion snapshots are reconciled with streamed text before silence detection. An answer present in a finalized text part, message item, or terminal response output is retained without a redundant recovery request. Usage and reasoning remain provider-reported; text reconstruction does not infer token counts or change cache options.

HTTP response-body read failures and normalized streams missing a terminal event retain transport classification. The Session runner applies the bounded physical-attempt schedule to safe failures and recognized transient provider-error events, even after draft output. Each HTTP/SSE attempt uses an isolated connection; reconnecting does not rotate the prompt-cache key, imply a cache miss, or change provider cache controls.

A safe reconnect without dispatched tools reuses the logical provider request and increments the physical-attempt count. When dispatched tools have durable outcomes, recovery closes the current Step and starts a new tool-free logical request from those results, without stored Responses continuation. It does not reroute to a different model. Each physical attempt contributes only its last reported usage and is priced at its own route and context tier. The Step totals and provider-request records retain those amounts even when retry discards the draft.

## Defaults

The default efficiency policy is:

```jsonc
{
  "efficiency": {
    "title": "local",
    "prompt_cache": {
      "anthropic_ttl": "adaptive",
      "openai_mode": "auto",
      "openai_extended_retention": false,
      "family_scope": "session",
    },
    "openai_responses_continuation": "auto",
    "openai_responses_state": "stored",
  },
}
```

| Setting                                      | Default    | Effect                                                                                                                                                                                                 |
| -------------------------------------------- | ---------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `title`                                      | `local`    | Generates deterministic Session titles without a provider request.                                                                                                                                     |
| `helper_models.title`, `.goal`               | `session`  | Selects each helper independently; a hidden agent's explicit model still takes precedence.                                                                                                             |
| `helper_models.compaction.main`, `.subagent` | `session`  | Local compaction selects the helper model; an explicit configured value wins over an agent-pinned model, while `session` uses the owner Session's model precedence. Codex remote compaction uses the owner's model and invokes the helper only if remote compaction fails. |
| `prompt_cache.anthropic_ttl`                 | `adaptive` | One hour for root Session steps; five minutes for child Sessions and helper requests. The TTL never changes within a request source.                                                                   |
| `prompt_cache.openai_mode`                   | `auto`     | Combines explicit stable-prefix breakpoints with OpenAI's managed latest-message breakpoint on supported direct GPT-5.6-and-later routes.                                                              |
| `prompt_cache.openai_extended_retention`     | `false`    | Does not request `24h` retention for pre-GPT-5.6 OpenAI families unless explicitly enabled.                                                                                         |
| `prompt_cache.family_scope`                 | `session`  | Keeps provider cache keys Session-local; `family-experiment` permits compatible selected-context requests on the direct public OpenAI HTTP route to share a family-scoped key. |
| `openai_responses_continuation`              | `auto`     | Allows compatible durable response-ID continuation when direct OpenAI Responses uses `stored` state and effective storage is enabled.                                                                  |
| `openai_responses_state`                     | `stored`   | Direct OpenAI Responses sends `store: true`; `stateless` sends `store: false` and uses durable opaque replay state instead of response-ID continuation.                                                |

Set `title` to `model` when model-generated titles are required. Explicit `/goal <text>` calculation always uses the hidden goal agent; `agents.goal.system` supplies its pre-prompt. Model precedence is `agents.goal.model`, then `efficiency.helper_models.goal`, then the current Session model. An invalid configured model fails calculation rather than falling back. Ordinary prompts and goal resume make no new goal-calculation request. Selective-compaction manifest generation remains model-assisted and uses the selected compaction helper, but activation is governed by mechanical validation and immutable context revisions rather than summary replacement.

## Stable provider prefix

The prompt-cache namespace is derived from the model-visible prefix and sharing boundaries, including:

- project and Location identity;
- provider, catalog model, and account identity;
- cache-policy revision;
- effective permission rules;
- final hooked system content;
- final provider-visible tool definitions.

The baseline namespace excludes the Session ID, context revision, ordinary history, variant and route ID. Equivalent namespace inputs therefore record the same namespace and system/tool digests. Default provider-visible `prompt_cache_key` values remain Session-scoped on every key-carrying route: direct OpenAI, ChatGPT Codex, GitHub Copilot, OpenRouter and OpenAI-compatible routes. Each key derives from the Session ID and baseline namespace. This keeps default sibling keys separate; it does not establish provider cache residency or guarantee a hit. Continuation separately fences route, variant, connection and effective options. OpenRouter receives a separate Session-local `session_id` for sticky routing. ChatGPT Codex uses its Session-local key for cache, thread and client-request headers and, on its explicit WebSocket route, socket affinity. Keys do not rotate on a timer or because of a low reported hit ratio. Context-revision or history-tail changes alone do not change the baseline namespace or default key. Provider, catalog model, account, policy revision, permissions, system or tool changes can change that baseline. Each compaction job uses its own taskless child Session and `compaction` namespace; helper records and continuation remain separate from the owner.

### Selected context and compatible family experiments

The `subagent` tool can select up to eight distinct parent message IDs with `shared_context.message_ids`. Eligible sources are nonempty plaintext user messages without attachments or agent mentions, and completed successful assistant messages containing only text. Selection preserves the supplied order. System observations, reasoning, tools, attachments, foreign or missing messages are rejected. Rendered context is limited to 32 KiB and the complete initial prompt to 64 KiB, measured in UTF-8 bytes; overflow fails rather than truncating evidence.

Source IDs are available in Session snapshot responses and TUI JSON exports. The model needs those IDs supplied explicitly; ordinary provider history does not expose them and the tool does not discover sources automatically. `metadata.sharedContext` is reserved for internal admission provenance. Caller-supplied values are removed on new prompt admission; ordinary metadata and plaintext remain intact.

The selected historical text precedes the child-specific task in the ordinary user prompt. It does not replace or reorder privileged instructions and carries no permissions or approvals. The first durable admission stores the text once and records source IDs, digest and the split boundary in metadata. Reissued launches reuse that admission after promotion or source pruning. Before admission, no immutable snapshot exists; explicit retries can resolve the first snapshot, while crash recovery never reconstructs or automatically replays an unadmitted launch. Historical `$skill` mentions do not activate skills; only the original task text is scanned.

On eligible public OpenAI Responses models, the historical prefix and task lower to separate text blocks, allowing a context-only breakpoint to survive different sibling tasks. The boundary preserves concatenated text and user authority. Codex remains key-only, and Anthropic retains its existing marker budget and rolling anchors. Reusing a suitable existing child through `subagent_control send` retains its established history without taking another snapshot or repeating the initial briefing.

`efficiency.prompt_cache.family_scope: "family-experiment"` is an opt-in experiment for direct public OpenAI HTTP Responses on GPT-5.6-and-later models with generated breakpoints enabled. It requires a valid admitted selected-context digest and verified account identity. The family root comes from stored Session ancestry, not prompt metadata. The experimental key partitions by that root, baseline namespace, actual model, variant, route, connection identity, effective semantic options and selected-context digest. Default keys and recorded baseline namespaces remain unchanged. Codex, WebSocket, OpenRouter and other routes retain Session-scoped identities. Response IDs, opaque state, socket ownership, usage attribution and permissions remain Session-local.

Offline comparison measures compiled prefix bytes, shared marked boundaries and identity partitions. These are structural measurements, not provider cache hits. Evaluate live changes using reported cache reads and writes, uncached input, time to first token and total task cost; absent measurements remain unreported. Longer retention, shared keys and higher hit ratios do not by themselves establish lower cost or increased subscription allowance.

The compaction helper keeps its invariant checkpoint template in stable system content; the previous checkpoint and changing conversation material stay in the user message. This isolates helper traffic while allowing repeated helper calls with identical namespace inputs to retain their helper key. An activated checkpoint changes the owner request's visible tail without changing its stable namespace or system/tool digests. The next owner row is labeled `compaction-reset`; whether the provider reports zero, partial, or reused cache reads remains provider-controlled. Later requests can extend and reuse the deterministic checkpoint prefix when every preceding provider-visible byte remains identical. When the provider keeps reporting the same cached-token count while eligible input grows, the ratio continues to fall without another local namespace change. YCoding preserves local cache identity but does not guarantee a cache-hit percentage or retention beyond provider-reported behavior.

The runner fences prepared requests with the active context revision. It samples the revision during preparation and again before creating provider-request ledger ownership or incrementing a physical attempt. A mismatch discards the candidate and prepares against the activated revision without recording the stale candidate as a request or attempt.

Hooked provider-visible tools are ordered by name and their JSON schema object keys are canonicalized before request compilation. Their tool digest and emitted schema therefore agree even when hook discovery or schema insertion order differs. Tool-output messages retain their chronological position.

Repository recall materializes unchanged source revisions as untrusted user context at the original point in the input chain, ahead of later assistant output, tool results and prompts. Recall receipts describe selection and do not supply provider input. The runner checks current source and access before replay; a covered prompt's references are omitted after compaction. Direct OpenAI Responses sends full history while it includes a recall block, so a stored response ID cannot carry revoked text into a later request.

Catalog model identity remains part of that sharing namespace and the durable request record. Cache-family capability, minimum-prefix, retention, and adaptive-TTL decisions use the executable provider API model ID, so a catalog alias receives the policy of the model it actually calls.

CodeMode keeps its single provider-visible `execute` definition fixed. Visible built-in, plugin, and MCP tools remain dynamically discoverable at runtime, but a catalog change does not rewrite the `execute` schema or description. Direct definitions advertised by `codemode: false` are part of the provider-visible tool prefix and can change its digest when they change. Stable local identity does not guarantee a provider cache hit.

For text-only models, the image-analysis fallback reuses each successful description per image content digest, vision model, and effective prompt for the life of the runtime process. Every later step therefore replays byte-identical description text in the user message and makes no further vision request for that image. A failed analysis is not reused, and a runtime restart analyzes each image once more.

## Provider capability matrix

Claude Code account requests use the native Anthropic Messages route and report provider cache counters per request. Antigravity sends stateless full-history Google Interactions requests on the selected plan profile. Google controls prefix reuse and quota accounting; absent cache fields remain unreported.

| Provider route                         | Placement and identity                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   | Retention behavior                                                                                                                                                                            | Usage diagnostics                                                                                         |
| -------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------- |
| Anthropic Messages | Inline cache controls on tools, system, and two rolling message anchors: the newest cacheable message and the last cacheable message before the latest assistant message, which is the previous request's final anchor. A large parallel tool fan-out therefore cannot move both anchors beyond the provider's 20-block lookback. Public API-key requests use this direct route without Claude Code request translation. Signed thinking, including empty thinking that carries only a signature, and redacted thinking are replayed unchanged. | Adaptive five-minute or one-hour TTL when the model has a published extended-TTL profile. | Provider cache reads and writes are preserved separately. Writes reported in the one-hour `cache_creation` bucket are priced at twice the base input rate; aggregate-only write reports use the catalog write price. |
| Claude Code OAuth                      | Native Anthropic Messages placement with the managed Claude Code identity, stable Session header, billing prefix, selected profile binding, and the same tools, system text and rolling message anchors as the direct route.                                                                                                                                                | Adaptive five-minute or one-hour TTL under the selected model's native Messages policy; YCoding owns compaction.                                                                        | Reported cache reads and writes remain separate; missing fields stay unreported. Public API-key behavior is unchanged. |
| Antigravity Google Interactions        | Direct OAuth bearer request to `interactions:createPerUserQuota` with the fixed OpenClaw identity headers, `store: false`, full typed history, tools, and selected reasoning level. | Google-controlled prefix reuse; YCoding sends no explicit cache resources or API-key fallback. | Interaction usage is normalized; plan cost is zero and missing cache fields stay unreported. |
| Google Vertex Anthropic                | Same Anthropic-compatible placement and TTL policy.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      | Same capability-gated TTL behavior.                                                                                                                                                           | Provider-reported categories are normalized.                                                              |
| Amazon Bedrock Converse                | Native `cachePoint` placement on the same stable and rolling boundaries.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 | One-hour markers only when selected by a supported policy.                                                                                                                                    | Cache reads and writes remain distinct.                                                                   |
| OpenRouter                             | Defaults to the stateless `/responses` route with a Session-scoped `prompt_cache_key` and a separate `session_id` provider-session identity for sticky routing. Replayed reasoning items, including encrypted content, assistant `phase`, and tool metadata use the OpenAI Responses metadata namespace, so follow-ups keep them. Top-level automatic `cache_control` is sent only for Anthropic models. OpenAI GPT-5.6-and-later models receive `input_text` breakpoints, `include: ["reasoning.encrypted_content"]`, and `reasoning.context: "all_turns"`; request-wide `prompt_cache_options` is sent only in explicit mode because automatic caching is OpenRouter's default. Explicit AI SDK providers retain their bounded inline marker behavior. Non-Anthropic models receive no Anthropic cache policy.                                                                                                                                                                                                                                           | Adaptive five-minute or one-hour Anthropic TTL on profiled Anthropic models and five minutes on other Anthropic models; OpenAI GPT-5.6-and-later prefixes keep OpenRouter's documented 30-minute minimum; otherwise provider-controlled. | Reported cache categories and request cost are normalized.                                                |
| Direct OpenAI Responses before GPT-5.6 | Implicit prefix caching with a stable Session-scoped prompt-cache key.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  | Optional `24h` retention only for allowlisted model families.                                                                                                                                 | Cached input and cache-write tokens are normalized when reported.                                         |
| Direct OpenAI Responses GPT-5.6+       | Public API-key route with a stable Session-scoped `prompt_cache_key`, `reasoning.context: "all_turns"`, one combined system-text marker, and the most recent eligible non-volatile user, local tool-result, and chronological system-update text boundaries. Breakpoints are emitted only on Responses `input_text` blocks; assistant replay always uses `output_text` and is never marked. A marked local tool result uses `function_call_output.output` content blocks without changing structured media. `auto` reserves one of OpenAI's latest 50 read candidates for the managed implicit breakpoint unless a volatile suffix makes that request explicit. `explicit` disables the managed breakpoint and uses only explicit candidates. | `prompt_cache_options.ttl: "30m"`, the provider's only supported minimum lifetime, is sent in `auto` and `explicit` modes; it is not a hard expiry and OpenAI has a separate 24-hour maximum. | Cached input and billable cache-write tokens are normalized separately when reported.                     |
| ChatGPT Codex Responses backend        | Subscription backend using HTTP/SSE by default (`openai-codex-responses`) and a distinct explicitly selected WebSocket route (`openai-codex-websocket-responses`). Each configured HTTP/SSE Physical Attempt uses an isolated connection; WebSocket affinity remains separate and neither route falls back to the other. Clean WebSocket strict-extension follow-ups may send `previous_response_id` plus only the new suffix while retaining `store: false`; a failed exchange keeps the last successful anchor so an ordinary retry repeats that incremental request. Every Codex model is key-only: YCoding emits no `prompt_cache_breakpoint`, `prompt_cache_options`, or `prompt_cache_retention`. The `session-id`, `thread-id`, and `x-client-request-id` headers all match the Session-scoped cache key. Reasoning models request `include: ["reasoning.encrypted_content"]` with or without a selected effort variant, so stateless replay keeps their reasoning items. | Backend-controlled. Connection isolation does not establish or change cache reuse; request-shape tests do not verify live reuse.                                                               | Reported cached input and cache-write tokens are normalized separately; omitted fields remain unreported. |
| GitHub Copilot Responses | Stateless full-history replay with `store: false` and a stable Session-scoped `prompt_cache_key`. Models that advertise reasoning effort request `include: ["reasoning.encrypted_content"]` with or without a selected variant. Follow-ups replay retained encrypted reasoning and local tool outputs directly without provider-stored item references. Models outside the `gpt-5`, `gpt-5.1`, and `gpt-5.2` families send `context_management` server compaction at 90% of the advertised prompt limit, or 50,000 tokens when the limit is unreported. The returned encrypted compaction item is stored privately, replayed on later stateless requests, and everything before it is omitted. | Provider prefix caching may apply; stored Responses continuation is disabled. Server compaction replaces the covered history with the encrypted item. | Cached input and cache-write tokens are normalized separately when reported; omitted fields remain unreported. Replay is not treated as continuation. |
| GitHub Copilot Chat (Claude) | Claude models that Copilot serves only through Chat Completions receive message-level `copilot_cache_control: { type: "ephemeral" }` on the system prompt and the two rolling message anchors, at most four markers per request. GPT, Gemini, and Grok Chat models receive no markers. | Provider-controlled; the Chat field carries no TTL. | Provider-reported cached input is normalized. |
| OpenAI-compatible gateways | Stable provider identity where supported; unsupported direct-OpenAI fields are omitted. | No direct OpenAI retention field is assumed. | Provider-reported usage is normalized without inventing unsupported capabilities. DeepSeek Chat cache hits reported only as top-level `prompt_cache_hit_tokens` are normalized as cache reads. |
| Gemini and Vertex Gemini               | Provider implicit prefix caching; no inline cache markers are injected.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  | Provider-controlled.                                                                                                                                                                          | Cached-content tokens are normalized when reported.                                                       |

Claude Code adaptive thinking can add one request when the provider rejects a thinking block bound to a different conversation. The retry uses the provider's `drop_block` control without changing the local transcript or cache markers. Later requests for the same Session, provider, model, and account identity and generation send that control from the start. The provider may drop incompatible thinking from its processed input; neither the retry nor retained cache markers guarantee a cache hit. Other Anthropic Messages routes make the same single retry per rejected request without retaining the setting.


Runpod Ollama Jobs report cached input reads when the worker returns `prompt_eval_cached_count` alongside `prompt_eval_count`. YCoding clamps inconsistent cached counts to the inclusive evaluated input total and retains missing counts as unreported. Provider-reported `prompt_eval_duration`, `eval_duration`, and `load_duration` are recorded as optional nanosecond timings in the request ledger and latest Session usage summary; they are never fed back into a model prompt. Runpod vLLM uses `usage.prompt_tokens_details.cached_tokens` when present. Neither route sends OpenAI cache controls; cache retention and worker placement belong to the serving deployment. The current Runpod route exposes no verified inference-worker identity or affinity control.

The model cache-profile table also records the minimum prefix size for known Anthropic, OpenAI, and Gemini families. A prefix below that minimum is reported as `below-minimum`; it is not treated as a transport or cache-policy failure.

For GPT-5.6 `auto` placement, requests without a plugin-owned volatile suffix retain managed implicit mode and reserve one read candidate for the provider's tail breakpoint. When a plugin-owned volatile message trails the request, YCoding compiles that request with explicit mode instead: the suffix retains its volatile classification, receives no generated marker, and all 50 read candidates are available for stable explicit boundaries. A compatible stored-response continuation omits the plugin-owned volatile suffix before compilation and therefore remains implicit. Configured pure-implicit requests that omit `prompt_cache_options` are unchanged.

GPT-5.6 and later use exact breakpoint prefixes; YCoding does not use the 128-token partial-prefix behavior. OpenAI considers at most the latest 50 breakpoints for reads and supports Responses breakpoints on `input_text`, `input_image`, and `input_file` blocks. YCoding emits only `input_text` breakpoints: one combined system marker followed by the newest eligible non-volatile user, local tool-result, and chronological system-update text boundaries. Assistant replay remains `output_text` and never receives a breakpoint. In `auto` mode without a plugin-owned volatile suffix, at most 49 explicit candidates are emitted because the managed implicit breakpoint reserves the remaining read candidate; when the system marker exists, up to 48 rolling markers remain. A trailing plugin-owned volatile suffix makes that compiled request explicit, preserves the suffix without a marker, and permits 50 explicit candidates before it. In `explicit` mode, at most 50 explicit candidates are emitted; when the system marker exists, up to 49 rolling markers remain. This keeps both the stable system anchor and recent rolling prefixes inside the provider read window instead of allowing unbounded historical markers to displace them. A marked local tool result uses an `input_text` block inside `function_call_output.output`; existing structured image blocks remain unchanged and unmarked. Tool definitions, tool calls, provider-executed tool results, and plugin-owned volatile messages receive no generated marker. OpenAI can create up to four new writes per request: implicit mode uses one slot for its managed breakpoint and the latest three explicit candidates, while explicit mode uses the latest four explicit candidates. OpenAI currently bills GPT-5.6+ public-API cache writes at 1.25 times uncached input and reports them as `cache_write_tokens`; YCoding preserves and reports `cached_tokens` and `cache_write_tokens` independently without inferring missing values. Exact prefix identity, at least 1,024 rendered tokens, and stable keys remain provider prerequisites; OpenAI documents approximately 15 RPM per key as its routing threshold.

The public OpenAI API-key route and the ChatGPT/Codex subscription backend are distinct capabilities. Public GPT-5.6+ Responses can receive the explicit breakpoint and request-wide cache-option fields above. Every Codex model is key-only: YCoding emits none of `prompt_cache_breakpoint`, `prompt_cache_options`, or `prompt_cache_retention`. Its `session-id`, `thread-id`, and `x-client-request-id` headers all equal the Session-scoped `prompt_cache_key`; sibling subagents retain separate identities. Codex uses HTTP/SSE by default; only explicit `transport: "websocket"` enables process-local WebSocket affinity. Codex remains `store: false`; its WebSocket `previous_response_id` optimization is process-local. A failed WebSocket exchange retains the last successful anchor for an exact incremental retry, while restart or request-identity mismatch sends canonical full history because no compatible anchor exists. On HTTP/SSE, the first `x-codex-turn-state` response header is returned on later requests with the same user-message boundary and account; the routing token is process-local and never appears in public telemetry. Codex retention and cache reuse remain provider-controlled and are not established by request-shape tests; no hit rate is guaranteed.

Codex compaction uses an owner-model Responses request ending in `compaction_trigger`, with the same instructions, tools, and Session-scoped cache identity. A completed response must contain one valid encrypted `compaction` item. The durable checkpoint retains recent real user messages within a 64,000-token budget, then privately replays that item only to the matching provider, model, and variant. On an incompatible model switch, canonical history remains available without the ciphertext. Failed remote attempts fall back to the configured local compaction helper; the helper setting does not change the model used for a successful remote request. Every attempt is accounted under the owner Session. Wire-shape fixtures establish construction and recovery, not live subscription-backend acceptance or a cache-hit guarantee.

Responses assistant item `phase` values (`commentary` and `final_answer`) are retained in provider metadata and replayed on later direct or Codex Responses requests. OpenAI documents phase replay for GPT-5.3 Codex and later as a performance requirement; dropping it can degrade follow-up behavior and can also change the exact model-visible prefix.

Codex preserves trusted chronological system updates as native `system` input rather than moving them into the implicit-cache-eligible user channel. Direct public OpenAI Responses and GitHub Copilot Responses also preserve those updates natively for GPT-5.6-and-later IDs, regardless of implicit or explicit cache-breakpoint mode; earlier IDs retain the escaped chronological-system fallback. TeamView is a durable chronological Synthetic user-authority message on every provider route, including Codex. This request-shape rule does not guarantee backend cache reuse. On the public OpenAI Responses endpoint, durable chronological system updates receive explicit text breakpoints in `auto` and `explicit` modes. Their role, position, and content remain intact. Normal Session-state observations are durable chronological System messages, are replayed without `volatile: true`, and receive these breakpoints; a changed state appends a new message rather than rewriting an earlier prefix. A separate plugin-provided trailing message explicitly flagged `volatile: true` receives no generated breakpoint and can select explicit mode. The flag controls request caching and continuation handling; it does not define whether the source data is persisted and is not sent as an OpenAI field. `implicit` mode adds no automatic explicit markers.

Automatic TeamView observations exclude operational revisions and timestamps while retaining decision-relevant child state and questions. Stable selection and canonical JSON prevent metadata-only churn from growing model history; explicit inspection and durable task records retain that metadata. Only a changed projected observation is appended, and existing messages are never regenerated from the current task table. See [durable runtime observations](runtime.md#durable-runtime-observations). Session-state goal/todo/permission updates remain intact.

Prepared requests preserve append-only chronological observations, a prior eligible explicit boundary when a volatile suffix changes hybrid mode to explicit, early and recent anchors as history grows, and exclusion of public cache controls on Codex. In the Rust runtime, adapters that wrap chronological system text keep a volatile system update in a separate input item instead of merging it into the preceding user input. The update retains its text and position. For supported reasoning models, a named profile can reuse the earlier effort baseline only when the account identity and request namespace still match; a profile name alone never establishes continuity.

For a provider benchmark, separate cold requests from repeated warm requests on the same model, route, and workload. Calculate request hit rate as the fraction of requests reporting a positive cached-input count among requests with cache telemetry. Calculate cached input share as total cached input divided by total input over the same reported requests. Report telemetry coverage and leave unreported counts unknown. Local request and replay tests do not establish live cache residency, hit rate, latency, or cost savings.

Direct GPT-5.6 Responses requests send `reasoning.context: "all_turns"` and `context_management: [{ type: "compaction", compact_threshold: 200000 }]`. In `stored` state mode, compatible later requests may send `previous_response_id` plus only the new suffix. In `stateless` mode, YCoding sends `store: false`, retains the returned opaque encrypted compaction item outside public messages, replays it only for the same provider model, and omits input before that provider boundary. The native `web_search` tool is provider-executed and its returned call item is replayed on stateless follow-ups. This is OpenAI-hosted search, not Core's provider-independent local Exa/Parallel `websearch` tool. YCoding exposes no standalone `/responses/compact` endpoint.

## Adaptive Anthropic TTL

Adaptive TTL depends only on the request source and the model profile, and a source never changes its TTL. Changing a breakpoint's TTL partway through a Session misses every cache entry written earlier and rewrites the whole prefix.

| Request source                                          | Adaptive TTL |
| ------------------------------------------------------- | ------------ |
| Root Session step (human-paced)                         | one hour     |
| Child Session step (subagent, machine-paced)            | five minutes |
| Title, goal, and compaction helper requests (one-shot)  | five minutes |

The one-hour bucket lets a root Session's cached conversation survive think-time gaps between prompts, and it costs more per written token. Machine-paced and one-shot requests use the cheaper five-minute bucket.

Explicit `5m` and `1h` settings apply to every request source. Models without a published extended-TTL profile always use five minutes.

## OpenAI Responses continuation

Stored continuation is a durable Session row fenced by context revision and continuation generation.

A later step sends `previous_response_id` and only the new message suffix when all fingerprint fields still match:

- Session ID, context revision, and continuation generation;
- direct OpenAI Responses route;
- selected provider/model/variant;
- connection identity;
- prompt-cache namespace;
- system digest;
- tool digest;
- generation and semantic OpenAI options;
- tool choice, response format, cache policy, and safe HTTP options;
- effective `store: true` and `openai_responses_state: "stored"`.

Current tools are still sent on a continued request. The system prompt is not resent, because the stored response chain already contains it as a system input item and the matching system digest guarantees it is unchanged. The volatile-context digest is recorded, but a plugin-owned volatile suffix mismatch is tolerated when the stable fingerprint and represented message boundary match; plugin-owned volatile messages are omitted from the incremental request. `openai_responses_continuation` controls reuse but does not override `openai_responses_state`; selecting `stateless` prevents response-ID continuation.

GitHub Copilot Responses does not participate in stored continuation or direct OpenAI breakpoint/options controls. Discovered Copilot Responses models explicitly set `store: false`, so each follow-up sends full selected history with a stable Session-scoped `prompt_cache_key`. Models that advertise reasoning effort request `include: ["reasoning.encrypted_content"]` even without a selected effort variant, so their reasoning remains replayable. Stateless replay serializes retained encrypted reasoning and local tool outputs directly and emits no `item_reference` for that reasoning metadata. Copilot-specific options take precedence when both generic and Copilot options are configured.

Continuation reuse is invalidated on:

- a new local context revision;
- Session deletion or an explicit clear path;
- connection, model, route, namespace, system, tool, option, represented-boundary, or generation mismatch;
- a step without a clean response ID;
- provider-state rejection.

When a continued request receives a recognized stale-continuation invalid-request error before observable assistant output — an explicit `previous_response_id` rejection, or a bare `invalid_prompt` on a stored continuation — YCoding clears the response ID and retries the same logical request once with full canonical history. The request ledger records one logical request, two physical attempts, and `fallback`. A generic `Invalid request` without continuation-specific text, a context-overflow classification, and any second failure follow the normal provider error path and are not retried as continuation again.

OpenAI server-side compaction is provider request semantics, not a prompt-cache hit and not a local `session_context_revision`. Local selective compaction can invalidate continuation and change the model-visible history without changing the canonical transcript; provider cache telemetry continues to report only provider-reported cache categories.

## Request diagnostics

Session Speed is provider-counted throughput when every pooled sample is provider-timed, otherwise estimated received-output throughput marked `≈`; neither is provider decode speed. It estimates received text, reasoning and tool arguments over actual observations in the trailing five seconds; an estimated sample requires a positive token delta and at least one second between endpoints. During an active request its live sample is shown when available, else its live final in tool and terminal phases. After settlement the rate pools tokens and duration across the selected provider/model's eight most recent eligible samples, independent of effort and profile. Retained provider-request records restore settled history after reload or model reselection. Usage throughput and percentiles use a separate population: provider counts only, a provider duration of at least one second first, and observed windows of at least one second otherwise; means and generation percentiles are omitted below three samples. Session estimates do not enter accounting, consumption, pricing, quota or measured percentiles.

The Provider Usage command contains two separate sections:

- external quota or credit windows reported by the active providers;
- local `YCoding requests` telemetry for the current Session.

The local section reports:

| Field              | Meaning                                                                                                    |
| ------------------ | ---------------------------------------------------------------------------------------------------------- |
| Logical requests   | Distinct model/helper requests owned by YCoding.                                                           |
| Transport attempts | Physical HTTP or WebSocket attempts, including retry and continuation fallback attempts.                   |
| Helpers            | Title, goal, and compaction requests.                                                                      |
| Continued          | Logical requests completed through stored OpenAI Responses state.                                          |
| Fallbacks          | Continued requests that retried once with full history.                                                    |
| Raw input          | Non-cached input tokens reported by providers.                                                             |
| Raw cache read     | Provider-reported cached input tokens.                                                                     |
| Raw cache write    | Provider-reported cache creation/write tokens.                                                             |
| Raw output         | Output tokens minus separately reported reasoning. This includes hidden reasoning when the provider does not supply a split. |
| Raw reasoning      | Provider-reported reasoning tokens.                                                                        |
| Estimated cost     | Sum of known request estimates from catalog or provider-reported pricing, with priced and unpriced request counts. |
| Last invalidation  | Why the latest request did not retain or reuse the preceding prefix/state.                                 |
| Namespace          | First eight characters of the latest prompt-cache namespace.                                               |

Displayed costs are estimates, not provider bills. An unpriced request contributes nothing to the known subtotal; that is not a zero-price observation. New Step records preserve this distinction after the individual provider-request record expires. Older zero-cost records without pricing provenance cannot establish whether the request was priced at zero.

The Session rail and subagent economics intentionally omit a prefix-stability label. They retain the measured hit ratio and provider-reported cache read/write tokens because a stable local namespace describes request identity, not a cache-hit guarantee. When provider terminal usage arrives before local tool execution finishes, an instance-local diagnostics event updates these last-step values immediately instead of waiting for the tool-settlement boundary; durable provider-request and assistant projections remain the restart authority after the step becomes terminal. During automatic or mandatory local compaction, the Session rail uses the job's durable admission pressure to show the current local estimate against the safe input cap with an `est` label instead of retaining the prior provider step's occupancy. This temporary context estimate does not alter or relabel provider cache telemetry.

OpenAI ChatGPT/Codex and Anthropic Claude Code connections retain the selected model's catalog prices instead of replacing them with zero. Their Session cost is an API-equivalent list-price estimate for comparing model usage; it is not the subscription invoice or remaining plan allowance. Provider quota reporting remains a separate read-only surface. Codex cache usage parsing is field-based: `cached_tokens` and `cache_write_tokens` remain separate categories regardless of model-family detection. The committed models.dev snapshot supplies release-time OpenAI and Anthropic master data, runtime refreshes may update it, and explicit context tiers take precedence over the `context_over_200k` field so GPT-5.6 long-context pricing starts at its documented 272K boundary.

### Invalidation labels

| Value                    | Interpretation                                                                 |
| ------------------------ | ------------------------------------------------------------------------------ |
| `first-request`          | No preceding request exists for comparison.                                    |
| `compaction-reset`       | This is the owner's first provider request after an ended compaction.          |
| `model-switched`         | The provider, catalog model, or profile changed since the preceding request.    |
| `model-variant-switched` | The normalized model variant changed since the preceding request.              |
| `stable-hit`             | The provider reported cached input reuse.                                      |
| `prefix-changed`         | More than one stable-prefix component changed.                                 |
| `system-prefix-changed`  | The model-visible system prefix changed.                                       |
| `tool-prefix-changed`    | Provider-visible tool definitions changed while the system prefix stayed equal. |
| `below-minimum`          | The cacheable prefix is shorter than the model's published minimum.            |
| `provider-not-reported`  | The route can cache, but the provider did not report read or write categories. |
| `cache-disabled`         | The selected route or policy has no active cache mechanism.                    |
| `retry-fallback`         | A physical retry or stored-continuation fallback occurred.                     |

Historical provider-request records without a variant decode as the `default` variant. A settled request reports compaction, move, revert, or model resets and changes to the system or tool digest before a partial cache read can receive `stable-hit`. Move and revert use `prefix-changed` when no more specific reason applies. System changes take precedence over tool changes. A fallback retains `retry-fallback`, and an unsettled request retains `provider-not-reported`.

## Privacy and persistence

The following are durable because they are required for bounded diagnostics:

- request source and selected model identity;
- logical request ordinal and physical attempt count;
- normalized raw token categories;
- optional estimated cost;
- continuation/full/fallback classification;
- cache invalidation reason.

The following remain internal and are not exposed by the public Session log or diagnostics endpoint:

- prompt content;
- complete prompt-cache keys;
- system and tool digests;
- OpenAI response IDs;
- provider response bodies;
- credentials and authentication material.

The public diagnostics response exposes only an eight-character namespace prefix. Adaptive TTL recovery reads normalized cache counts already stored in the provider-request ledger; it adds no new durable state. Stored-response continuation state is durable but response IDs remain absent from Session history, public diagnostics, logs, and the provider-request ledger.

## Reproducible measurement

Run the offline compiled-request and identity checks:

```bash
bun test --cwd packages/core test/session-cache-efficiency.test.ts test/session-runner-cache.test.ts
```

These fixtures compare selected-context and flattened requests, count shared marked boundaries and UTF-8 prefix bytes, enforce identity partitions and marker limits, and check Codex, Anthropic, OpenRouter and Gemini controls. They use synthetic inputs without provider traffic. Live cache reads, writes, latency and cost remain unreported.

Run the deterministic runtime benchmark against a freshly built TUI artifact:

```bash
bun run build:tui
bun run smoke:runtime
```

The benchmark uses local fake providers and a local stdio MCP server. Prediction runs only on explicit request, so the fixture's pinned request counts, costs, and cache-prefix assertions contain no prediction traffic. It performs:

1. two ordinary requests with a provider-reported cache write followed by a cache read;
2. one Session containing two real `read` tool continuations, producing three logical and three physical provider requests;
3. another Session with the same provider-visible prefix;
4. an MCP CodeMode catalog replacement and reconnection;
5. a third equivalent Session whose namespace must remain unchanged;
6. a native OpenAI Responses tool turn with `store: true`;
7. one rejected `previous_response_id` attempt and one full-history fallback under the same logical request.

The current fixture pins these accounting results:

```text
Tool loop:       logical 3, physical 3, input 1500, cache read 1900, cache write 100, output 15, reasoning 15, cost $0.001875
OpenAI fallback: logical 2, physical 3, fallback 1, input 1200, cache read 900, cache write 100, output 10, reasoning 10, cost $0.001455
```

The smoke command fails if the namespace changes after the MCP catalog reload, if continued input resends represented history, if the fallback omits canonical history, or if request/token/cost accounting changes.

When the OpenAI scenario lacks the expected fallback diagnostics, the smoke command reports a durable Session execution error when present before reporting missing request accounting.

For provider-backed measurements, compare runs only when provider, model, variant, system, permissions, tools, prompt sequence, and timing window are identical. Record raw read/write/input categories separately; do not infer a cache miss from telemetry the provider did not report.

## Source ownership

- Cache placement and model profiles: `packages/ai/src/cache-policy.ts`, `packages/ai/src/cache-profile.ts`.
- Configured Codex HTTP connection isolation: `packages/ai/src/route/client.ts`, `packages/ai/src/route/executor.ts`.
- Provider lowering: `packages/ai/src/protocols`.
- Session retry and logical transport recovery: `packages/core/src/session/runner/llm.ts`, `packages/core/src/session/runner/retry.ts`.
- Namespace, adaptive TTL, continuation, and request ledger: `packages/core/src/session`.
- Public diagnostics contracts: `packages/schema/src/session-cache-diagnostics.ts` and `packages/protocol/src/groups/session.ts`.
- Provider Usage presentation: `packages/tui/src/routes/session/provider-usage.tsx`.
- Deterministic benchmark: `packages/cli/script/runtime-smoke.ts`.
