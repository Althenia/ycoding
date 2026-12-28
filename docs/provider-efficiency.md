# Provider efficiency

This document describes the YCoding provider-efficiency contract: request amplification, prompt caching, OpenAI Responses state, diagnostics, privacy boundaries, and reproducible verification. Provider-side Responses compaction, local selective compaction, and prompt caching are separate mechanisms.

## Goals

YCoding reduces provider usage without changing the logical agent result by:

- avoiding model calls for work that can be performed locally;
- keeping provider-visible tools and system prefixes stable;
- applying provider-native prompt-cache controls only where the route and model support them;
- reusing compatible stored OpenAI Responses state through durable, fingerprinted Session continuation;
- measuring logical requests separately from physical transport attempts;
- reporting raw provider tokens and catalog/provider cost estimates, with unpriced requests marked incomplete rather than priced at zero.

Adaptive Anthropic TTL is chosen from the request source alone and needs no runtime or durable state. Stored Responses continuation and opaque stateless replay state are durable but are never authoritative Session transcript content.

For requests on the same model and instruction epoch, the runner preserves the ordered logical input prefix across tool results, promoted input, instruction updates, and text-only recovery. Stateless Responses builds the authorized input without a durable response ID. A provider compaction item can cover earlier input, and a live WebSocket can reuse its own validated boundary. Stored Responses continuation sends only the delta tied to the previous response ID; the logical input includes the prior request and response. Anthropic cache breakpoints roll across content blocks, so compare message content without `cache_control` metadata. Native Anthropic text-only requests retain tool definitions and set `tool_choice` to `none`; a change to that choice can affect how the provider processes messages. The focused wire checks run with `cargo test --locked -p ycoding-core --test prompt_prefix_stability` from the repository root.

[Text-only recovery](./runtime.md#steps-and-provider-attempts) adds at most one logical Step for the current input, not an attempt or model fallback. It uses the same model and account without a synthetic user message or stored Responses continuation. Request history excludes failed or truncated assistant text and reasoning, while settled tool outcomes remain available. Recovery and correction instructions and failed-hook notices remain at their original Session positions while their anchors remain authorized and in context. Reopening a Session does not turn those notes into user turns or repeat a tool call. Every route sends the same Session-decorated definitions and sets tool choice to `none`; after a call rejected in such a Step, the next recovery Steps omit the definitions.

An ACP tool-result continuation can open a fresh downstream conversation when the old tool receiver has ended. It uses recorded tool outcomes, not a replay of the old calls. A compatible Antigravity conversation reuses the process and rechecks denies; opening a new connection runs the full connection policy. The [ACP execution contract](./acp-agent-backends-plan.md#antigravity-acp-isolation) defines the launch boundary and what is retained when a fresh Antigravity prompt reaches its byte bound. Direct OAuth requests use the normal retained history and compaction rules; they do not pass through that ACP limit.

Responses completion snapshots are reconciled with streamed text before silence detection. An answer present in a finalized text part, message item, or terminal response output is retained without a redundant recovery request. Usage and reasoning remain provider-reported; text reconstruction does not infer token counts or change cache options.

HTTP response-body read failures and normalized streams missing a terminal event retain transport classification. The Session runner applies the bounded physical-attempt schedule to safe failures and recognized transient provider-error events, even after draft output. Each HTTP/SSE attempt uses an isolated connection; reconnecting does not rotate the prompt-cache key, imply a cache miss, or change provider cache controls.

A safe reconnect reuses the logical provider request and increments the physical-attempt count. An unsettled stream does not release local tool calls, and an attempt with possible unresolved provider-side effects is not replayed. Each physical attempt contributes only its last reported usage and is priced at its own route and context tier. A missing price or unmeasured attempt prevents a complete Step price. The Step totals and provider-request records retain measured token subtotals even when retry discards the draft.

The [Google Meet participant](./meeting-intelligence.md#google-meet-participant) has a separate live audio connection. It does not use Session continuation, tools or prompt caches. Each reconnect starts with fresh public instructions, never the private engineering history, previous audio or pending speech.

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
| `helper_models.compaction.main`, `.subagent` | `session`  | Local compaction selects the helper model; an explicit configured value wins over an agent-pinned model, while `session` selects the owner Session model directly. A provider without a helper route uses the local canonical checkpoint generator without provider substitution. Codex Sessions compact through this local compaction helper. |
| `prompt_cache.anthropic_ttl`                 | `adaptive` | When markers are sent, request one hour for eligible root Session steps and five minutes for children and compaction helpers.                                                                   |
| `prompt_cache.openai_mode`                   | `auto`     | Combines explicit stable-prefix breakpoints with OpenAI's managed latest-message breakpoint on supported direct GPT-5.6-and-later routes.                                                              |
| `prompt_cache.openai_extended_retention`     | `false`    | Does not request `24h` retention for pre-GPT-5.6 OpenAI families unless explicitly enabled.                                                                                         |
| `prompt_cache.family_scope`                 | `session`  | Keeps provider cache keys Session-local; `family-experiment` permits compatible selected-context requests on the direct public OpenAI HTTP route to share a family-scoped key. |
| `openai_responses_continuation`              | `auto`     | Allows compatible durable response-ID continuation when direct OpenAI Responses uses `stored` state and effective storage is enabled.                                                                  |
| `openai_responses_state`                     | `stored`   | Direct OpenAI Responses sends `store: true`; `stateless` sends `store: false` and disables durable response-ID continuation. An eligible live socket may still reuse a local anchor.                                                |

Set `title` to `model` when model-generated titles are required. Explicit `/goal <text>` calculation always uses the hidden goal agent; `agents.goal.system` supplies its pre-prompt. Model precedence is `agents.goal.model`, then `efficiency.helper_models.goal`, then the current Session model. An invalid configured model fails calculation rather than falling back. Ordinary prompts and goal resume make no new goal-calculation request. Selective-compaction manifest generation remains model-assisted and uses the selected compaction helper, but activation is governed by mechanical validation and immutable context revisions rather than summary replacement.

## Stable provider prefix

The baseline namespace includes project, directory, workspace, provider, catalog model, account identity, policy revision and an optional compaction scope. It excludes Session ID, context revision, history, variant, route, permissions, system text and tools. System and tool digests track the emitted definitions separately. The runner enforces current permissions before dispatch; unchanged keys do not preserve access. A real folder move changes Location identity and starts a new instruction epoch. A date update or persistent-mode renewal appends to the eligible history rather than rewriting prior entries.

Default provider-visible `prompt_cache_key` values remain Session-scoped on every key-carrying route: direct OpenAI, ChatGPT Codex, OpenRouter and OpenAI-compatible routes. Each key derives from the Session ID and baseline namespace. This keeps default sibling keys separate; it does not establish provider cache residency or guarantee a hit. Continuation separately fences route, variant, connection and effective options. OpenRouter receives a separate Session-local `session_id` for sticky routing. ChatGPT Codex uses its Session-local key for cache, thread and client-request headers and, on its explicit WebSocket route, socket affinity. Keys do not rotate on a timer or because of a low reported hit ratio. Context-revision or history-tail changes alone do not change the baseline namespace or default key. Provider, catalog model, account or policy revision changes can change that baseline. Each compaction job uses its own taskless child Session and `compaction` namespace; helper records and continuation remain separate from the owner.

### Project context

The Session runner asks `coordination::Service::continuity_for` for the caller's current view. The active Master sees Project outcomes, workers and decisions. A live supervisor sees only the members it owns. A member root sees only its own worker state. Both narrower views include only currently linked work, its decisions and dependencies visible in that scope. Other descendants and standalone Sessions receive no Project package. A pause, stale owner, lost membership or explicit deny withholds the package. A member can receive a brief without acquiring the `project` tool.

`apps/core/src/session/runner/project_context.rs` separates each outcome's literal objective and acceptance from mutable progress. Exclusions belong in the objective or a scoped decision; constraints and input references can be recorded as decisions. The activity blocks identify tasks, dependencies, owners, priorities, state, pending or uncertain effects, stops and available evidence. A checkpoint is a temporary note, not authority. To reuse a worker, match its recorded Session and task to the outcome, check pending work and send just the change. The package neither dispatches work nor grants tool access.

The runner adds these blocks as untrusted, user-role JSON after extension hooks and before [automatic Recall](./cue-retrieval.md#receipts-and-restore). They are neither system instructions nor actual user inputs. The 32 KiB budget applies to the current selection and counts escaped UTF-8 bytes including headers. When valid scoped Project data exceeds 32 KiB, dispatch does not fail: the runner retains whole role-scoped entries within the budget and emits discoverable omission markers rather than truncating individual objectives, acceptance checks, or decisions mid-entry or dropping full stored records. Temporary notes use only remaining space and provider headroom. A `truncated` marker indicates shortened evidence or omitted entries (such as older closed work or overflowed role-scoped entries), not shortened requirements or deleted records. No new tool rights are invented: `project continuity` reads leave only a receipt (`revision`, `changed`, `truncated`) and `work` lookups remain Master-only under existing authority. The normal input gate can compact Session history; it cannot shorten an exclusion to fit.

The private `session-project-context` row keeps each Project block already sent, its sequence position and the scope it was sent under: group, Master, role, owner, agent, permission digest and visible members. While the current scope still covers that one, a sent block stays unchanged where it is, so tool results, new prompts, retries and restart keep the prefix. When space permits, the runner appends changed values and short closing entries for items that leave the view. The newest entry for an item is current. The current budget limits new entries, not the accumulated history. Sent blocks can together exceed 32 KiB. They still count toward normal input pressure; compaction, not another selection pass, can replace a covered prefix. Only provider telemetry can establish actual reuse. Lost or changed authority, such as a released member or another owner, role, agent or permission, discards the retained blocks at once. A compaction checkpoint covering a position starts a fresh placement. Move, committed revert and deletion clear the row. Version 0.4.6 reads only its own `session-project-layout` row, which is left untouched, so a Session opens in either version.

Each physical attempt, including a retry, checks the scoped revision before opening the provider stream. Requests carrying Project data use full Responses replay rather than a stored response ID or WebSocket delta. The runner does not retain opaque compaction items or OpenAI reasoning references from those requests. A direct `project continuity` read leaves a receipt with the revision and change flags, not another copy of the snapshot. The brief never supplies a Codex turn ID or becomes a Session message, compaction source or [memory concept](./memory.md#what-memory-is-not).

### Selected context and compatible family experiments

The `subagent` tool can select up to eight distinct parent message IDs with `shared_context.message_ids`. Eligible sources are nonempty plaintext user messages without attachments or agent mentions, and completed successful assistant messages containing only text. Selection preserves the supplied order. System observations, reasoning, tools, attachments, foreign or missing messages are rejected. Rendered context is limited to 32 KiB and the complete initial prompt to 64 KiB, measured in UTF-8 bytes; overflow fails rather than truncating evidence.

Source IDs are available in Session snapshot responses and TUI JSON exports. The model needs those IDs supplied explicitly; ordinary provider history does not expose them and the tool does not discover sources automatically. `metadata.sharedContext` is reserved for internal admission provenance. Caller-supplied values are removed on new prompt admission; ordinary metadata and plaintext remain intact.

The selected historical text precedes the child-specific task in the ordinary user prompt. It does not replace or reorder privileged instructions and carries no permissions or approvals. The first durable admission stores the text once and records source IDs, digest and the split boundary in metadata. Reissued launches reuse that admission after promotion or source pruning. Before admission, no immutable snapshot exists; explicit retries can resolve the first snapshot, while crash recovery never reconstructs or automatically replays an unadmitted launch. Historical `$skill` mentions do not activate skills; only the original task text is scanned.

On eligible public OpenAI Responses models, the historical prefix and task lower to separate text blocks, allowing a context-only breakpoint to survive different sibling tasks. The boundary preserves concatenated text and user authority. Codex remains key-only, and Anthropic retains its existing marker budget and rolling anchors. Reusing a suitable existing child through `subagent_control send` retains its established history without taking another snapshot or repeating the initial briefing.

`efficiency.prompt_cache.family_scope: "family-experiment"` is an opt-in experiment for direct public OpenAI HTTP Responses on GPT-5.6-and-later models with generated breakpoints enabled. It requires a valid admitted selected-context digest and verified account identity. The family root comes from stored Session ancestry, not prompt metadata. The experimental key partitions by that root, baseline namespace, actual model, variant, route, connection identity, effective semantic options and selected-context digest. Default keys and recorded baseline namespaces remain unchanged. Codex, WebSocket, OpenRouter and other routes retain Session-scoped identities. Response IDs, opaque state, socket ownership, usage attribution and permissions remain Session-local.

Offline comparison measures compiled prefix bytes, shared marked boundaries and identity partitions. These are structural measurements, not provider cache hits. Evaluate live changes using reported cache reads and writes, uncached input, time to first token and total task cost; absent measurements remain unreported. Longer retention, shared keys and higher hit ratios do not by themselves establish lower cost or increased subscription allowance.

The compaction helper keeps its invariant checkpoint template in stable system content; the previous checkpoint and changing conversation material stay in the user message. This isolates helper traffic while allowing repeated helper calls with identical namespace inputs to retain their helper key. An activated checkpoint changes the owner request's visible tail without changing its stable namespace or system/tool digests. The next owner row is labeled `compaction-reset`; whether the provider reports zero, partial, or reused cache reads remains provider-controlled. Later requests can extend and reuse the deterministic checkpoint prefix when every preceding provider-visible byte remains identical. When the provider keeps reporting the same cached-token count while eligible input grows, the ratio continues to fall without another local namespace change. YCoding preserves local cache identity but does not guarantee a cache-hit percentage or retention beyond provider-reported behavior.

Each helper pass covers the next history batch that fits the input budget and merges a valid checkpoint into the last accepted one. A timeout, unavailable response, or invalid or oversized checkpoint stops further helper requests. Local completion starts at the first unprocessed batch and keeps accepted checkpoint content within the existing byte and reduction budgets. A shared deadline and pass limit cap helper work. `compaction_helper_passes` counts helper attempts per helper-enabled manifest build; `compaction_local_fallback` distinguishes timeouts from unusable helper results without recording prompts or summaries.

The runner fences prepared requests with the active context revision. It samples the revision during preparation and again before creating provider-request ledger ownership or incrementing a physical attempt. A mismatch discards the candidate and prepares against the activated revision without recording the stale candidate as a request or attempt.

Hooked provider-visible tools are ordered by name and their JSON schema object keys are canonicalized before request compilation. Their tool digest and emitted schema therefore agree even when hook discovery or schema insertion order differs. Tool-output messages retain their chronological position.

Repository recall materializes unchanged source revisions as untrusted user context at the original point in the input chain, ahead of later assistant output, tool results and prompts. Recall receipts describe selection and do not supply provider input. The runner checks current source and access before replay; a covered prompt's references are omitted after compaction. Direct OpenAI Responses sends full history while it includes a recall block, so a stored response ID cannot carry revoked text into a later request.

Catalog model identity remains part of that sharing namespace and the durable request record. Cache-family capability, minimum-prefix, retention, and adaptive-TTL decisions use the executable provider API model ID, so a catalog alias receives the policy of the model it actually calls.

CodeMode keeps its single provider-visible `execute` definition fixed. Visible built-in, plugin, and MCP tools remain dynamically discoverable at runtime, but a catalog change does not rewrite the `execute` schema or description. Direct definitions advertised by `codemode: false` are part of the provider-visible tool prefix and can change its digest when they change. Stable local identity does not guarantee a provider cache hit.

For text-only models, the image-analysis fallback reuses each successful description per image content digest, vision model, and effective prompt for the life of the runtime process. Every later step therefore replays byte-identical description text in the user message and makes no further vision request for that image. A failed analysis is not reused, and a runtime restart analyzes each image once more.

## Provider capability matrix

The [direct Claude Code connection](./configuration.md#claude-code-account-profiles) defaults to Claude Code 2.1.358. Its user agent and billing prefix use the configured client version unless the user agent has its own override. The billing prefix and profile metadata use the same entrypoint. The default beta list omits `prompt-caching-scope-2026-01-05`. Opus 5.5 and 5.6, Sonnet 5.5 and 5.6, Haiku 5.5, Fable 5.1 and 5.2, and Mythos 5.2 request `per-turn-control-2026-07-01`. These models also request `mid-conversation-tool-changes-2026-07-01`. Other models can support tool changes without requesting per-turn controls. The [direct route](../apps/ai/src/claude_code.rs) selects these flags after model ID normalization. Haiku requests keep the effort setting only on models that support it.

Claude Code account requests on the default Claude Code Messages route (`providers.anthropic.route: "oauth"`) use the native Anthropic Messages placement and preserve provider cache counters when supplied. The table rows for Claude Code OAuth and Antigravity Google Interactions describe only those routes. On the two ACP routes (`claude-agent-acp` when `providers.anthropic.route: "acp"`, and `agy acp`, the Antigravity route while no Antigravity OAuth profile is saved) the downstream agent builds its own inference requests, so YCoding places no cache controls and sees only the usage the agent reports. Antigravity with a saved OAuth profile sends stateless full-history Google Interactions requests on the selected plan profile. Google controls prefix reuse and quota accounting; absent cache fields remain unreported.

| Provider route                         | Placement and identity                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   | Retention behavior                                                                                                                                                                            | Usage diagnostics                                                                                         |
| -------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------- |
| Anthropic Messages | Inline cache controls on tools, system, and two rolling message anchors: the newest cacheable message and the last cacheable message before the latest assistant message, which is the previous request's final anchor. A large parallel tool fan-out therefore cannot move both anchors beyond the provider's 20-block lookback. Public API-key requests use this direct route without Claude Code request translation. Signed thinking, including empty thinking that carries only a signature, and redacted thinking are replayed unchanged. | Adaptive five-minute or one-hour TTL when the model has a published extended-TTL profile. | Provider cache reads and writes are preserved separately. Writes reported in the one-hour `cache_creation` bucket are priced at twice the base input rate; aggregate-only write reports use the catalog write price. |
| Claude Code OAuth                      | Native Anthropic Messages placement with the managed Claude Code identity, stable Session header, billing prefix, selected profile binding, and the same tools, system text and rolling message anchors as the direct route.                                                                                                                                                | Adaptive five-minute or one-hour TTL under the selected model's native Messages policy; YCoding owns compaction.                                                                        | Reported cache reads and writes remain separate; missing fields stay unreported. Public API-key behavior is unchanged. |
| Antigravity Google Interactions        | Direct OAuth bearer request to `interactions:createPerUserQuota` with the fixed OpenClaw identity headers, `store: false`, full typed history, tools, and selected reasoning level. | Google-controlled durable implicit prefix caching; YCoding sends no explicit cache resources or API-key fallback. | Interaction usage is normalized under `gemini-prefix-cache`; missing cache fields remain unreported and the request does not establish any plan charge. |
| OpenRouter                             | Defaults to the stateless `/responses` route with a Session-scoped `prompt_cache_key` and a separate `session_id` provider-session identity for sticky routing. Replayed reasoning items, including encrypted content, assistant `phase`, and tool metadata use the OpenAI Responses metadata namespace, so follow-ups keep them. Top-level automatic `cache_control` is sent only for Anthropic models. OpenAI GPT-5.6-and-later models receive `input_text` breakpoints, `include: ["reasoning.encrypted_content"]`, and `reasoning.context: "all_turns"`; request-wide `prompt_cache_options` is sent only in explicit mode because automatic caching is OpenRouter's default. Explicit AI SDK providers retain their bounded inline marker behavior. Qwen models (`qwen/…`) receive `input_text` breakpoints on the system prompt and the newest inputs, with text tool results as content blocks, for explicit-cache endpoints. Provider translation to `cache_control` and actual reuse are not verified by the request. Other non-Anthropic models receive no Anthropic cache policy or marker.                                                                                                                                                                                                                                           | Adaptive five-minute or one-hour Anthropic TTL on profiled Anthropic models and five minutes on other Anthropic models; retention and any write charge are determined downstream. | Reported cache categories and request cost are normalized.                                                |
| Direct OpenAI Responses before GPT-5.6 | Implicit prefix caching with a stable Session-scoped prompt-cache key.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  | Optional `24h` retention only for allowlisted model families.                                                                                                                                 | Cached input and cache-write tokens are normalized when reported.                                         |
| Direct OpenAI Responses GPT-5.6+       | Public API-key route with a stable Session-scoped `prompt_cache_key`, `reasoning.context: "all_turns"`, one combined system-text marker, and the most recent eligible non-volatile user, local tool-result, and chronological system-update text boundaries. Breakpoints are emitted only on Responses `input_text` blocks; assistant replay always uses `output_text` and is never marked. While `prompt_cache_options` is sent, a text tool result is a `function_call_output.output` content block whether marked or not; structured media is unchanged. `auto` reserves one of OpenAI's latest 50 read candidates for the managed implicit breakpoint unless a volatile suffix makes that request explicit. `explicit` disables the managed breakpoint and uses only explicit candidates. | `prompt_cache_options.ttl` supports `"30m"` (default) and `"12h"` minimum reuse lifetimes in `auto` and `explicit` modes; these are not hard expiries and OpenAI applies a separate 24-hour maximum. | Cached input and billable cache-write tokens are normalized separately when reported.                     |
| ChatGPT Codex Responses backend        | Subscription backend using HTTP/SSE by default (`openai-codex-responses`) and a distinct explicitly selected WebSocket route (`openai-codex-websocket-responses`). Each configured HTTP/SSE Physical Attempt uses an isolated connection; WebSocket affinity remains separate and neither route falls back to the other. Clean WebSocket strict-extension follow-ups may send `previous_response_id` plus only the new suffix while retaining `store: false`; a failed exchange keeps the last successful anchor so an ordinary retry repeats that incremental request. Every Codex model is key-only: YCoding emits no `prompt_cache_breakpoint`, `prompt_cache_options`, or `prompt_cache_retention`. The `session-id`, `thread-id`, and `x-client-request-id` headers all match the Session-scoped cache key. Reasoning models request `include: ["reasoning.encrypted_content"]` with or without a selected effort variant, so stateless replay keeps their reasoning items. | Backend-controlled. Connection isolation does not establish or change cache reuse; request-shape tests do not verify live reuse.                                                               | Reported cached input and cache-write tokens are normalized separately; omitted fields remain unreported. |
| OpenAI-compatible gateways | Stable provider identity where supported; unsupported direct-OpenAI fields are omitted. | No direct OpenAI retention field is assumed. | Provider-reported usage is normalized without inventing unsupported capabilities. |
| Gemini | Provider durable implicit prefix caching; no inline cache markers are injected. | Provider-controlled. | Cached-content tokens are normalized when reported. |

Anthropic Messages preserves supported native server-tool history in native blocks. Provider-executed calls unknown to Anthropic and their matching results are replayed as assistant text observations, not as native or locally executable tool blocks. A malformed Anthropic-native result still fails request preparation.

Claude Code adaptive thinking can add one request when the provider rejects a thinking block bound to a different conversation. The retry uses the provider's `drop_block` control without changing the local transcript or cache markers. Later requests for the same Session, provider, model, and account identity and generation send that control from the start. The provider may drop incompatible thinking from its processed input; neither the retry nor retained cache markers guarantee a cache hit. Other Anthropic Messages routes make the same single retry per rejected request without retaining the setting.

The model cache-profile table also records the minimum prefix size for known Anthropic, OpenAI, and Gemini families. A prefix below that minimum is reported as `below-minimum`; it is not treated as a transport or cache-policy failure.

For GPT-5.6 `auto` placement, requests without a plugin-owned volatile suffix retain managed implicit mode and reserve one read candidate for the provider's tail breakpoint. When a plugin-owned volatile message trails the request, YCoding compiles that request with explicit mode instead: the suffix retains its volatile classification, receives no generated marker, and all 50 read candidates are available for stable explicit boundaries. A continued request still includes any unrepresented volatile item in its suffix. Volatility affects marker placement, not whether to send that item. Configured pure-implicit requests that omit `prompt_cache_options` are unchanged.

GPT-5.6 and later use exact breakpoint prefixes; YCoding does not use the 128-token partial-prefix behavior. OpenAI considers at most the latest 50 breakpoints for reads and supports Responses breakpoints on `input_text`, `input_image`, and `input_file` blocks. YCoding emits only `input_text` breakpoints: one combined system marker followed by the newest eligible non-volatile user, local tool-result, and chronological system-update text boundaries. Assistant replay remains `output_text` and never receives a breakpoint. In `auto` mode without a plugin-owned volatile suffix, at most 49 explicit candidates are emitted because the managed implicit breakpoint reserves the remaining read candidate; when the system marker exists, up to 48 rolling markers remain. A trailing plugin-owned volatile suffix makes that compiled request explicit, preserves the suffix without a marker, and permits 50 explicit candidates before it. In `explicit` mode, at most 50 explicit candidates are emitted; when the system marker exists, up to 49 rolling markers remain. This keeps both the stable system anchor and recent rolling prefixes inside the provider read window instead of allowing unbounded historical markers to displace them. While `prompt_cache_options` is sent, every text tool result on the Responses routes is an `input_text` block inside `function_call_output.output`, marked or not, and the `openai-chat` route sends user text, assistant text and text tool results as content parts in the same way, so a tool result can carry a marker and a marker that moves or leaves the 50-candidate window never changes the form of an item already sent. Existing structured image blocks remain unchanged and unmarked. Tool definitions, tool calls, provider-executed tool results, and plugin-owned volatile messages receive no generated marker. Chat Completions usage reports cache reads as `prompt_tokens_details.cached_tokens`, `prompt_cache_hit_tokens` or a top-level `cached_tokens`; YCoding reads all three. OpenAI can create up to four new writes per request: implicit mode uses one slot for its managed breakpoint and the latest three explicit candidates, while explicit mode uses the latest four explicit candidates. YCoding preserves `cached_tokens` and `cache_write_tokens` independently without inferring missing values. Exact prefix identity, at least 1,024 rendered tokens, and stable keys remain provider prerequisites; OpenAI documents approximately 15 RPM per key as its routing threshold.

The public OpenAI API-key route and the ChatGPT/Codex subscription backend are distinct capabilities. Public GPT-5.6+ Responses can receive the explicit breakpoint and request-wide cache-option fields above. Every Codex model is key-only: YCoding emits none of `prompt_cache_breakpoint`, `prompt_cache_options`, or `prompt_cache_retention`. Its `session-id`, `thread-id`, and `x-client-request-id` headers all equal the Session-scoped `prompt_cache_key`; sibling subagents retain separate identities. Codex uses HTTP/SSE by default; only explicit `transport: "websocket"` enables process-local WebSocket affinity. Codex remains `store: false`; its WebSocket `previous_response_id` optimization is process-local. A failed WebSocket exchange retains the last successful anchor for an exact incremental retry, while restart or request-identity mismatch sends canonical full history because no compatible anchor exists. On HTTP/SSE, Codex reuses the first `x-codex-turn-state` response header for the same cache key, account, and user prompt. A new user prompt starts a new turn; TeamView updates, skill activations, and shell results do not, even when sent with the `user` role. Requests without an identified user prompt neither store nor send turn state. The routing token stays in process memory and never appears in public telemetry. Codex retention and cache reuse remain provider-controlled and are not established by request-shape tests; no hit rate is guaranteed.

Codex compaction runs through the configured local compaction helper, producing a local selective-compaction checkpoint without calling a remote Codex compaction endpoint. Low-level encrypted compaction item primitives exist in `apps/ai` for wire encoding and replay, but the Core runner does not invoke remote Codex compaction. Every local compaction attempt is accounted under its compaction helper Session.

Responses assistant item `phase` values (`commentary` and `final_answer`) are retained in provider metadata and replayed on later direct or Codex Responses requests. OpenAI documents phase replay for GPT-5.3 Codex and later as a performance requirement; dropping it can degrade follow-up behavior and can also change the exact model-visible prefix.

Codex preserves trusted chronological system updates as native `system` input rather than moving them into the implicit-cache-eligible user channel. Direct public OpenAI Responses also preserves those updates natively for GPT-5.6-and-later IDs, regardless of implicit or explicit cache-breakpoint mode; earlier IDs retain the escaped chronological-system fallback. TeamView is a durable chronological Synthetic user-authority message on every provider route, including Codex. This request-shape rule does not guarantee backend cache reuse. On the public OpenAI Responses endpoint, durable chronological system updates receive explicit text breakpoints in `auto` and `explicit` modes. Their role, position, and content remain intact. Normal Session-state observations are durable chronological System messages, are replayed without `volatile: true`, and receive these breakpoints; a changed state appends a new message rather than rewriting an earlier prefix. A separate plugin-provided trailing message explicitly flagged `volatile: true` receives no generated breakpoint and can select explicit mode. The flag controls request caching and continuation handling; it does not define whether the source data is persisted and is not sent as an OpenAI field. `implicit` mode adds no automatic explicit markers.

Automatic TeamView observations are capped at 8 KiB (`TEAM_OBSERVATION_BYTES`, including shell jobs): every non-terminal child is included first with decision-relevant state and questions, and only the 8 most recently updated terminal children appear with `sessionID`, `agent`, `description` (at most 120 characters), `model`, and `state` without progress or question text. Any additional omitted children appear as `omittedByState` counts with one sentence noting that `subagent_control list` returns them. Operational revisions and timestamps are excluded, and stable selection and canonical JSON prevent metadata-only churn from growing model history; explicit `subagent_control list` / `team_view` reads (32 KiB cap) and durable task records retain full metadata. Only a changed projected observation is appended, and existing messages are never regenerated from the current task table. See [durable runtime observations](runtime.md#durable-runtime-observations). Session-state goal/todo/permission updates remain intact. Running-shell observations append when their selected state changes; they do not rewrite earlier input or start a new Codex HTTP turn.

Prepared requests preserve append-only chronological observations, a prior eligible explicit boundary when a volatile suffix changes hybrid mode to explicit, early and recent anchors as history grows, and exclusion of public cache controls on Codex. Adapters that wrap chronological system text keep each update in a separate input item instead of merging it into the preceding user input or earlier tool media. The update retains its text and position. For supported reasoning models, a named profile can reuse the earlier effort baseline only when the account identity and request namespace still match; a profile name alone never establishes continuity.

For a provider benchmark, separate cold requests from repeated warm requests on the same model, route, and workload. Calculate request hit rate as the fraction of requests reporting a positive cached-input count among requests with cache telemetry. Calculate cached input share as total cached input divided by total input over the same reported requests. Report telemetry coverage and leave unreported counts unknown. Local request and replay tests do not establish live cache residency, hit rate, latency, or cost savings.

Direct GPT-5.6 Responses requests send `reasoning.context: "all_turns"` and `context_management: [{ type: "compaction", compact_threshold: 200000 }]`. In `stored` state mode, compatible later requests may send `previous_response_id` plus only the new suffix. In `stateless` mode, YCoding sends `store: false`, retains the returned opaque encrypted compaction item outside public messages, replays it only for the same provider model, and omits input before that provider boundary. The native `web_search` tool is provider-executed and its returned call item is replayed on stateless follow-ups. This is OpenAI-hosted search, not Core's provider-independent local Exa/Parallel `websearch` tool. YCoding exposes no standalone `/responses/compact` endpoint.

## Adaptive Anthropic TTL

Adaptive TTL depends on the request source and model profile. Keeping it consistent avoids changing earlier marker metadata. The table describes requested lifetimes only for requests with generated cache markers.

| Request source                                          | Adaptive TTL |
| ------------------------------------------------------- | ------------ |
| Root Session step (human-paced)                         | one hour     |
| Child Session step (subagent, machine-paced)            | five minutes |
| Compaction helper requests                              | five minutes |

The one-hour bucket requests a longer opportunity for reuse. Only reported token counts and applicable rates support a cost estimate; this is not an invoice.

Explicit `5m` and `1h` settings select the requested TTL on eligible marked requests. Models without a published extended-TTL profile always use five minutes.

One-shot helpers omit generated markers; supported GPT requests use explicit mode without a breakpoint and Gemini 4 requests set `cacheControl.mode` to `OFF`. This does not establish zero writes. See [Runtime](./runtime.md#provider-prompt-caching) for the distinction between request identity and usage.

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
- ordered represented input, including the identity and metadata of previously sent volatile items;
- generation and semantic OpenAI options;
- tool choice, response format, cache policy, and safe HTTP options;
- effective `store: true` and `openai_responses_state: "stored"`.

Current tools are still sent on a continued request. The system prompt is not resent, because the stored response chain already contains it as a system input item and the matching system digest guarantees it is unchanged. Core sets `continuationInputStart` to the first unrepresented input, not the count of durable messages. A stored tool call does not cover its later result. A new note is a new item even when an earlier note has the same words. The adapter sends the entire suffix in order, including volatile updates. If the represented prefix changes or its identity cannot be established, use full authorized history rather than a response ID. `openai_responses_continuation` controls reuse but does not override `openai_responses_state`; selecting `stateless` disables durable response-ID continuation.

Continuation reuse is invalidated on:

- a new local context revision;
- Session deletion or an explicit clear path;
- connection, model, route, namespace, system, tool, option, represented-boundary, or generation mismatch;
- a Step without a clean response ID;
- provider-state rejection.

A direct Responses WebSocket in stored mode uses only the continuation approved for this request. A socket cannot substitute its last response ID for the approved ID or restore a rejected continuation merely because two inputs serialize to the same text. In stateless mode, a strict extension of a completed request on the same socket may use its process-local anchor. Reconnection or restart loses that anchor. Opaque compaction replay is independent of the socket.

Configured provider and model defaults cannot supply `previousResponseId` or `continuationInputStart`. The request must supply its own response ID and boundary. A full request or fallback cannot inherit either field, and a response ID alone does not authorize dropping earlier input. Other defaults, such as service tier or verbosity, still apply. On direct OpenAI HTTP and WebSocket routes, a custom body cannot change the resolved `store` value or insert, remove or replace `previous_response_id`. A conflicting value fails before transmission. Equal values and unrelated fields are allowed. This rule does not reinterpret third-party compatible provider bodies.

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

Read and write coverage are independent. A missing counter on any contributing attempt prevents a complete `cacheReadReported` or `cacheWriteReported` result for that counter. Keep known subtotals, including those reported before interruption. Explicit zero is evidence. A cache count alone does not establish total input: an inclusive Chat report needs an input total or both hits and misses. Calculate the share only against aligned `cacheReportedInput`; do not use context occupancy. See [durable provider-request usage](../specs/provider-usage.md#durable-provider-request-usage) for partial groups and denominator eligibility.

Displayed costs are estimates, not provider bills. An unpriced request contributes nothing to the known subtotal; that is not a zero-price observation. New Step records preserve this distinction after the individual provider-request record expires. Older zero-cost records without pricing provenance cannot establish whether the request was priced at zero.

Antigravity CLI pricing uses an explicit Antigravity catalog cost for the selected model when available, then the exact same model ID in its first-party catalog. It never borrows a similar model's rates. These estimates apply to reported tokens, not subscription charges; without catalog prices the request stays unpriced. The direct Antigravity OAuth route is separate.

Claude Code ACP preserves five-minute and one-hour cache-write counts from its message usage, merging updates to the same message before summing the messages in a Step. The one-hour writes use the Anthropic one-hour rate when estimating cost, without adding a second copy of those tokens to the cache-write total.

Claude Agent ACP reports structured `rate_limit`, `billing_error`, and `account_on_hold` prompt failures. YCoding classifies those failures without retaining raw provider details or treating them as account quota-window observations. Antigravity uses ACP `usage_update` for context occupancy and capacity only; malformed samples do not replace valid ones. Account quota for the Antigravity CLI route comes from its separate `agy usage --json` command. Neither context capacity nor cumulative ACP cost establishes remaining account quota.

The Session rail and subagent economics intentionally omit a prefix-stability label. They retain the measured hit ratio and provider-reported cache read/write tokens because a stable local namespace describes request identity, not a cache-hit guarantee. When provider terminal usage arrives before local tool execution finishes, an instance-local diagnostics event updates these last-step values immediately instead of waiting for the tool-settlement boundary; durable provider-request and assistant projections remain the restart authority after the step becomes terminal. During automatic or mandatory local compaction, the Session rail uses the job's durable admission pressure to show the current local estimate against the safe input cap with an `est` label instead of retaining the prior provider step's occupancy. This temporary context estimate does not alter or relabel provider cache telemetry.

OpenAI ChatGPT/Codex and Anthropic Claude Code connections retain the selected model's catalog prices instead of replacing them with zero. Their Session cost is an API-equivalent list-price estimate for comparing model usage; it is not the subscription invoice or remaining plan allowance. Provider quota reporting remains a separate read-only surface. Codex cache usage parsing is field-based: `cached_tokens` and `cache_write_tokens` remain separate categories regardless of model-family detection. The committed models.dev snapshot supplies release-time OpenAI and Anthropic master data, runtime refreshes may update it, and explicit context tiers take precedence over the `context_over_200k` field so GPT-5.6 long-context pricing starts at its documented 272K boundary.

### Direct API estimates and subscription usage

For public OpenAI Responses on GPT-6.2 Astra, GPT-6.2 Sol and GPT-6.3 Astra, the returned service tier determines the [token rates](https://developers.openai.com/api/docs/pricing) when reported. The long-context band starts above 272,000 input tokens. Fast (`priority` or `fast`) doubles Standard rates. GPT-6.2 Ultrafast uses three times Standard until March 1, 2027, 00:00 Pacific, then six times Standard. These are token estimates, not invoices or permission to use a tier. Organization and project restrictions still apply. A rejected tier never requests a cheaper or more expensive tier automatically.

The [Gemini API caching schedule](https://aistudio.google.com/docs/caching#gemini-4-caching-pricing-changes) applies to eligible online Gemini 4 requests, not Antigravity subscriptions or Gemini 3. For eligible writes reported from January 12, 2027, the estimator uses 1.25 times the applicable tier’s base input rate. The estimator compares calendar dates; Google does not specify an activation hour. Batch and earlier writes have no surcharge. [GenerateContent](https://aistudio.google.com/docs/caching?generate-content=true) accepts `cacheControl.mode` set to `OFF` to request no new writes. Existing prefixes remain eligible for reads; reported reads are estimated at 0.05 times the input rate. The default minimum five-minute eligibility window is not a measured hit. Without a reported write count, uncached input alone cannot establish the new charge. YCoding does not synthesize writes from misses. When the reported counts cannot establish the new charge, the request remains unpriced even after a catalog refresh.

[Machine monitoring](../specs/operational-monitoring.md) separates route and context cohorts. Compare cache hits, requested retention, estimated token costs and reported quota pressure independently. A subscription token estimate does not represent API spending or a measured quota deduction.

### Invalidation labels

| Value                    | Interpretation                                                                 |
| ------------------------ | ------------------------------------------------------------------------------ |
| `first-request`          | No preceding request exists for comparison.                                    |
| `compaction-reset`       | This is the owner's first provider request after an ended compaction.          |
| `model-switched`         | The provider, catalog model, or profile changed since the preceding request.    |
| `model-variant-switched` | The normalized model variant changed since the preceding request.              |
| `stable-hit`             | The provider reported cached input reuse.                                      |
| `prefix-changed`         | The stable namespace changed or the Session moved or reverted.                  |
| `system-prefix-changed`  | The model-visible system prefix changed.                                       |
| `tool-prefix-changed`    | Provider-visible tool definitions changed while the system prefix stayed equal. |
| `below-minimum`          | The cacheable prefix is shorter than the model's published minimum.            |
| `provider-not-reported`  | The route can cache, but the provider did not report read or write categories. |
| `cache-disabled`         | The selected route or policy has no active cache mechanism.                    |
| `retry-fallback`         | A physical retry or stored-continuation fallback occurred.                     |

Historical provider-request records without a variant decode as the `default` variant. A settled request reports compaction, move, revert, or model resets and changes to the system or tool digest before a partial cache read can receive `stable-hit`. Move and revert use `prefix-changed` when no more specific reason applies. System changes take precedence over tool changes. A changed namespace is `prefix-changed` even when the provider reads back part of the input; recorded cache counts remain independent. `below-minimum` requires a reported input total, not the sum of partial categories. A fallback retains `retry-fallback`, and an unsettled request retains `provider-not-reported`.

## Privacy and persistence

The following are durable because they are required for bounded diagnostics:

- request source and selected model identity;
- logical request ordinal and physical attempt count;
- normalized raw token categories;
- optional estimated cost;
- continuation/full/fallback classification;
- cache invalidation reason.

The following remain internal and are not exposed by the public Session log or the `session.diagnostics` operation:

- prompt content;
- complete prompt-cache keys;
- system and tool digests;
- OpenAI response IDs;
- provider response bodies;
- credentials and authentication material.

The public diagnostics response exposes only an eight-character namespace prefix. Adaptive TTL recovery reads normalized cache counts already stored in the provider-request ledger; it adds no new durable state. Stored-response continuation state is durable but response IDs remain absent from Session history, public diagnostics, logs, and the provider-request ledger.

## Reproducible measurement

Run the offline compiled-request and identity checks from the repository root:

```bash
cargo test --locked -p ycoding-core --test prompt_cache
cargo test --locked -p ycoding-core --test prompt_prefix_stability
cargo test --locked -p ycoding-ai --test cache_and_request
```

`prompt_cache` covers namespace and family-key identity partitions, selected-context markers, canonical tool definitions and usage reporting by route. `prompt_prefix_stability` compares requests across tool rounds, recovery, queued input, permission edits, local date changes, persistent-mode renewal, a folder move and compaction. Move and revert diagnostics are checked separately. `dots_native` drives synthetic native channel admissions through the runner to a loopback provider and checks sibling isolation. `cache_all_routes` checks lowered input separately from rolling marker placement. `cache_and_request` covers marker placement, budgets, TTL conflicts and model profiles. They use synthetic inputs without provider traffic. Live cache reads, writes, latency and cost remain unreported.

For provider-backed measurements, compare runs only when provider, model, variant, system, permissions, tools, prompt sequence, and timing window are identical. Record raw read/write/input categories separately; do not infer a cache miss from telemetry the provider did not report.

## Source ownership

- Cache placement, model profiles and the cache policy revision: `apps/ai/src/cache.rs`, `apps/ai/src/anthropic.rs`.
- OpenAI Responses option lowering and cache breakpoints: `apps/ai/src/openai_options.rs`, `apps/ai/src/openai_responses.rs`; ChatGPT Codex: `apps/ai/src/openai_codex.rs`.
- Provider error classification and retry delay: `apps/ai/src/provider_error.rs`.
- Session retry and logical transport recovery: `apps/core/src/session/runner/mod.rs`, `apps/core/src/session/runner/unfinished_ending.rs`.
- Namespace, adaptive TTL and canonical tool digests: `apps/core/src/session/prompt_cache.rs`.
- Stored Responses continuation and provider state: `apps/core/src/session/continuation.rs`, `apps/core/src/session/provider_state.rs`.
- Request ledger and invalidation labels: `apps/core/src/session/provider_request.rs`; cache and speed diagnostics: `apps/core/src/session/cache_diagnostics.rs`, `apps/core/src/session/diagnostics.rs`.
- Public diagnostics contract: `apps/schema/src/session_cache_diagnostics.rs` and the `session.diagnostics`, `session.usage` and `session.usageReport` operations in `protocol/ycoding/v5/session.proto`.
- Provider Usage presentation: `apps/tui/src/usage.rs`.

## Harness request accounting

Run `ycoding api usage.report --param group=source` to isolate `harness-reflect` from other requests. Older histories also hold `harness-probe`, `harness-propose` and `harness-compose` rows. Each row reports logical and physical calls, token totals, pricing coverage, and available timing distributions. Costs are recorded values or current-catalog estimates, not subscription invoices; unpriced requests remain unpriced. A provider that does not report usage cannot be reconstructed from an estimate, including the token estimate in `harness status`. Unknown token totals do not establish zero consumption or a zero cost. Missing timing remains absent. Historical calls rejected before source admission cannot be recovered by this report.
