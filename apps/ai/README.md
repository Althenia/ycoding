# ycoding-ai

Provider-native request lowering and incremental response settlement. This AGPL-3.0-only workspace crate depends on `ycoding-schema` and the approved HTTP, WebSocket, Compio, JSON, error, and tracing libraries. It does not own Sessions, permissions, provider discovery, configuration, credential storage, quota refresh, or durable events. Use Rust 1.98 or newer.

## Supported routes

| Provider                                      | Native boundary                                                   |
| --------------------------------------------- | ----------------------------------------------------------------- |
| OpenAI API                                    | `providers::openai`, Responses HTTP/WebSocket                     |
| Codex/ChatGPT subscription                    | `openai_codex`                                                    |
| Anthropic API and custom Messages endpoints   | `Route::anthropic_provider`, `Route::anthropic_compatible`        |
| Claude Code subscription                      | `claude_code`, with upstream account resolution                   |
| Antigravity                                   | `antigravity-acp` via `ai_sdk`                                    |
| OpenRouter                                    | `providers::openrouter`, stateless Responses                      |
| Grok subscription                             | `grok`, stateless xAI Responses over WebSocket with SSE fallback  |
| Custom OpenAI-compatible endpoints            | `providers::compatible`, Chat/Responses with an explicit base URL |
| Google Gemini                                 | `google::route`, `gemini` streamGenerateContent                   |
| Meeting audio                                 | `live::run`, Gemini Live, OpenAI Live (`/v1/live/sessions`), or OpenAI Realtime WebSocket |
| Conversational voice                          | `voice::connect`, Gemini Live, OpenAI Live (`/v1/live/sessions`), and OpenAI Realtime WebSockets |
| Standalone images                             | `image_providers::{openai, google}`                               |

Core selects the supported providers and custom OpenAI- or Anthropic-compatible endpoints through these native wire families. A compatible route does not register another built-in provider. Localhost and remote custom endpoints use the same explicit endpoint and authentication contracts.

`live::run` takes a resolved API key and the public instructions only. It uses the `voice` transport and provider state machines, removes work tools, and streams bounded PCM and input transcripts. Core owns the explicit Join action, host admission, playback, interruption and reconnect. See [Meeting setup](../../docs/meeting-intelligence.md#google-meet-participant).

## Inputs and execution

Supply a resolved `llm::Model`, `Request`, and `auth::Credential` from the upstream owner. Model/provider identifiers use Schema domain types. Credential identifiers remain upstream handles; secrets have redacted `Debug` implementations. Routes do not read ambient configuration or environment variables.

Resolution applies route defaults, model defaults, then request overrides. `Route::prepare` applies cache policy and lowers the protocol body; `wire_body` and `encoded_body` include permitted transport overlays. Protocol-owned fields cannot be overlaid. Query overrides preserve unrelated parameters; authentication runs after header/body assembly. JSON content type is authoritative. Anthropic protocol metadata uses the `anthropic` namespace for direct and compatible providers.

On Anthropic models that accept mid-conversation system messages, Anthropic Messages, the Claude Code route and the AI SDK Anthropic route send a Session system update as a native `system` message when it follows a user turn. An update that user input follows before the next assistant turn moves after that input, so it keeps system authority and never precedes a user message. An update after an assistant turn, or at the start of history, becomes escaped `<system-update>` text in a user turn. Empty effort-only `output_config` directives stay where Core placed them. The Claude Code route applies the same placement again after its tool-pair repair drops an unpaired call or result.

Inject a configured `cyper::Client` into `Executor`. `Executor::http_client` disables ambient proxies and redirects, and `Executor` limits each read wait to 10 minutes without imposing a total request deadline. `Executor::stream` returns an owned `EventStream`; `generate` assembles ordered output. Dropping the stream interrupts transport. `generate_object` forces a named tool; the caller validates its dynamic output schema.

The executor reports physical attempt `1`. SSE retry directives and failed HTTP body reads do not reconnect. A rejected WebSocket continuation does not become an HTTP request. Core owns bounded retries, interruption, and durable Step settlement. HTTP diagnostics distinguish connection, header, and body failures. They retain the sanitized status, request ID, retry hint and rate-limit scopes when the provider sends them.

## OpenAI, compatible routes and OpenRouter

`providers::Config` supplies explicit authentication, optional base URL, query parameters and `llm::Defaults`. `OpenAIConfig` adds organization/project headers and `Transport::Http` or `WebSocket`. Direct OpenAI exposes Responses; `providers::compatible` requires a base URL and selects `Api::Chat` or `Responses` without native OpenAI defaults.

GPT-5.6+ direct routes gate their explicit cache options and breakpoints; older supported models use retention fields. Generic compatible deployments stay key-only. Direct Responses defaults to retained reasoning context and server-compaction configuration. Protocol schema order governs encoded bytes.

Responses preserves encrypted reasoning and opaque compaction items, groups stateless summaries by item identity, reconciles final snapshots without duplication, and retains phase and citations. Hosted tools stay provider-executed. Chat accumulates interleaved tool arguments by index, preserves reasoning and thought fields and late signatures, separates split `<think>` content, and settles after final usage. Interrupted, truncated or refused turns cannot release native local tool calls. Unknown telemetry stays absent.

Chat appends each escaped chronological system update as a separate message, including after a user message or a tool image. For stored Responses, Core verifies the represented history and supplies `continuationInputStart`, the index of the first new message. The adapter sends every message from that boundary in order, including new volatile context, and keeps the current tools.

Direct OpenAI Responses rejects HTTP or WebSocket body overrides that change `store` or introduce, replace or remove `previous_response_id`. A stored request can reuse a socket, but the socket cannot substitute its own response ID or shorten the prepared input. With `store: false`, an eligible request can still reuse an in-memory anchor on the same socket. Replay and deltas include the same permitted body overrides as the prepared request. Changed wire options prevent reuse of a local response anchor.

Direct Responses and Codex send recognized GPT-6 `-fast` models under their base ID with the priority tier unless the request sets a tier explicitly. GPT-6.2 Sol and Astra accept `configuration_update` items for supported effort levels on direct Responses in standard reasoning mode, including fast and ultrafast service tiers. Pro reasoning mode and OpenRouter do not use these updates.

OpenRouter Responses rejects `store:true` and `previous_response_id`, preserves reasoning/usage and cache/session options, and emits top-level automatic cache control only for Anthropic model identities. It uses the shared error, transport, cancellation and redaction boundaries.

## Subscription routes

Codex binds resolved subscription credentials and optional account identity to its Responses endpoint. The [direct Claude Code route](../../docs/configuration.md#claude-code-account-profiles) defaults to Claude Code 2.1.358. `claude_code` owns its request headers, billing prefix and entrypoint metadata. It takes an upstream `Account` owner for account resolution and normalized quota observations; Core owns credential generation, source fencing, managed login and refresh. Credentials and account metadata are not HTTP body overlays.

## Standalone images

`image::Request` supports OpenAI generation/edits and Google Gemini image generation/edits independently from Session LLM execution. Explicit model/request HTTP options share authentication precedence and redacted failures. OpenAI supports ordered URL/file-ID JSON references and byte-preserving multipart uploads with protected model/prompt/image/mask fields. Absent usage is not zero. Invalid JSON, base64 and response shapes fail visibly.

## Conversational voice

`voice::connect(VoiceConfig, auth::Credential)` opens one full-duplex provider session, independent of the LLM Step executor. Run it on Compio. Supply the provider, trusted endpoint, speech-to-speech model, and its API key explicitly; instructions and voice are optional. Do not use a URL, model, or credential supplied by the remote voice client. AI reads no environment variables. WebSocket paths are provider-specific, `wss` is required except for literal loopback addresses, and credentials go in headers. Do not place credentials in URL fields. There is no redirect, provider fallback, reconnect, resumption, or command replay.

| Provider | Endpoint and credential | Setup and audio |
| --- | --- | --- |
| OpenAI Live | `OPENAI_LIVE_ENDPOINT`: `wss://api.openai.com/v1/live/sessions`; OpenAI API key in `Authorization: Bearer`. Example model/voice: `gpt-live-1.1` / `vesper` (also `gpt-live-1`). | Send `session.start` with `model`, `audio.format` (24 kHz PCM), optional `audio.output.voice`, optional `instructions`, and `delegation: {"type": "client"}` when not auditioning; wait for `session.started`. Send `input_audio.append` and receive `session.output_audio.delta`. |
| Gemini Live | `GEMINI_LIVE_ENDPOINT`: `wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent`; Gemini Developer API key in `x-goog-api-key`. Example model/voice: `gemini-4-live` / `Kore` (or `gemini-4-live-translate` / `Charon` with `TranslationConfig`). | Send `setup` with the `models/` resource, wait for `setupComplete`, send `realtimeInput.audio` with 16 kHz PCM; receive 24 kHz `serverContent.modelTurn` PCM. Stop or mute capture via `realtimeInput.audioStreamEnd` when input has been streaming. Translate mode sets `generationConfig.translationConfig` (`targetLanguageCode`, `echoTargetLanguage`) and enables input/output transcription without tools or sample audition. Enable non-blocking tools explicitly only on supported models via `gemini_async_tools`; the default is blocking. |
| OpenAI Realtime | `OPENAI_REALTIME_ENDPOINT`: `wss://api.openai.com/v1/realtime`; adapter appends the selected `model` query parameter, with an OpenAI API key in `Authorization: Bearer`. Example model/voice: `gpt-realtime-2.1` / `marin`. | Wait for `session.created`, send `session.update` with GA Realtime audio configuration, wait for `session.updated`. Send `input_audio_buffer.append` and receive `response.output_audio.delta`. Both directions use 24 kHz PCM. This is not GPT-Live, a transcription session, or a Codex credential route. |

Input is mono PCM16 little-endian, exactly 480 samples (960 bytes, 20 ms) per `VoiceCommand::Audio`. Each `VoiceEvent::Audio` carries an output ID and bytes in the same encoding, in full frames plus a possible short final frame at a clean output boundary. A consumer tracks the cumulative samples actually played for the output, not bytes received or queued. An interrupt identifies that output and cursor. OpenAI can cancel generation and truncate unplayed audio using `conversation.item.truncate` with the cursor converted to whole milliseconds. Gemini Live uses automatic activity detection for upstream barge-in; its public WebSocket contract has no operation to truncate provider history at a client playback sample. A valid local interrupt immediately drops that output and prevents late fragments from playing. Never reuse an output ID, input, or cursor across provider connections.

`submit`, `steer`, `status`, and `cancel_specific` are typed proposals, not authorizations. They contain no shell, approval, target Session, or global cancel capability. The caller resolves work IDs against its authorized conversation and sends a bounded typed result on the original provider call ID. OpenAI proposals are held until a completed response confirms the completed function item. Gemini emits complete `toolCall` envelopes and can revoke individual calls via `toolCallCancellation`. The caller must honor cancellation and treat terminal events as revoking unused proposals. The adapter never executes tools. `VoiceUsage` carries only reported token counts; missing counters stay absent and abrupt loss does not invent final usage.

`send` and `recv` can run concurrently on the same connection; read `recv` from one consumer. `Close` writes a normal WebSocket close, while a provider `GoAway` is surfaced as `Closed(ProviderGoingAway)` without resuming. Abrupt loss is an `Error`, followed by end of stream. On termination, queued audio and proposals are discarded. Bounded queues fail explicitly instead of indefinitely buffering; neither audio, credentials, provider bodies, transcripts, nor tool content should be recorded by the caller. Do not enable raw WebSocket frame logging.

Official references: [Gemini Live WebSocket reference](https://aistudio.google.com/api-reference/live), [Gemini Live capabilities](https://aistudio.google.com/docs/live-api/capabilities), [Gemini SDK WebSocket authentication](https://github.com/googleapis/go-genai/blob/main/live.go), [Gemini Live tools](https://aistudio.google.com/docs/live-api/tools), [OpenAI Realtime WebSockets](https://developers.openai.com/api/docs/guides/voice-websockets.md?api=realtime), [Realtime conversation and playback lifecycle](https://developers.openai.com/api/docs/guides/realtime-conversations.md), [Realtime client events](https://developers.openai.com/api/reference/resources/realtime/client-events), and [Realtime server events](https://developers.openai.com/api/reference/resources/realtime/server-events).

## Framing, cache and tools

SSE retains fragments across byte boundaries, rejects invalid UTF-8, supports LF, CRLF and CR, joins multiline data, and ignores empty data, comments and retry directives. Chat stops reading at `[DONE]` but still requires a finish reason; Responses requires a terminal response object. The executor gates local tool calls on a successful terminal result across protocols. WebSocket actors own connections and heartbeats; abnormal close or delayed heartbeat fails visibly.

Ordinary text, code, quoted controls and JSON examples are not tool calls. Only OpenAI-compatible Chat with a DeepSeek model accepts the standalone textual call envelope. All calls in it must name declared local tools allowed by the request's tool choice. A native tool call takes precedence. A partial call cannot be dispatched.

A cache read or write alone does not establish the input total. An explicit zero is a reported count. Chat can derive a missing prompt total from both hits and misses. Anthropic input excludes cache counts, so the adapter adds reported reads and writes once to reported uncached input. On routes with inclusive input, those counts are already part of the total. Each physical attempt has its own usage.

Cache policy is independent of quota reads and diagnostics. Tool schemas are normalized before provider lowering; local tool dispatch preserves validation, cancellation and success/error results. A route never executes a Session tool loop or owns durable events.

## Checks

Run checks from the repository root through the Cargo gate. `tests/openai_providers.rs` covers native/compatible defaults and OpenRouter stateless/cache/reasoning contracts. `tests/grok.rs` covers the Grok bearer headers, stateless body, encrypted reasoning and tool replay, usage, errors and the WebSocket-to-SSE fallback boundary. `tests/anthropic_system_placement.rs` covers Anthropic mid-conversation system placement on the public and Claude Code wire. `tests/images.rs`, `image_options.rs` and `media_transport.rs` cover image rules and actual loopback HTTP/recorded request bytes. Dedicated OpenAI, Claude Code, Gemini, AI SDK and transport suites cover streaming, cache, quota, native wire, tool continuation and cancellation against loopback stand-ins. Fixtures are offline; these tests do not certify live subscription access.

`cargo test --locked -p ycoding-ai --test voice_contract --test voice_gemini --test voice_openai --test voice_openai_live` exercises the actual voice transports against strict local WebSocket peers with synthetic PCM and keys. No account or audio device is needed.
