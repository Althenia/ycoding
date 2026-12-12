# ycoding-ai

Provider-native request lowering and incremental response settlement. This AGPL-3.0-only workspace crate depends on `ycoding-schema` and the approved HTTP, WebSocket, Compio, JSON, error, and tracing libraries. It does not own Sessions, permissions, provider discovery, configuration, credential storage, quota refresh, or durable events. Use Rust 1.98 or newer.

## Supported routes

| Provider                                      | Native boundary                                                   |
| --------------------------------------------- | ----------------------------------------------------------------- |
| OpenAI API                                    | `providers::openai`, Responses HTTP/WebSocket                     |
| Codex/ChatGPT subscription                    | `openai_codex`                                                    |
| Anthropic API and custom Messages endpoints   | `Route::anthropic_provider`, `Route::anthropic_compatible`        |
| Claude Code subscription                      | `claude_code`, with upstream account resolution                   |
| Antigravity                                   | `google_interactions` SSE and `antigravity-acp` via `ai_sdk` |
| OpenRouter                                    | `providers::openrouter`, stateless Responses                      |
| Custom OpenAI-compatible endpoints            | `providers::compatible`, Chat/Responses with an explicit base URL |
| Google Gemini                                 | `google::route`, `gemini` streamGenerateContent                   |
| Standalone images                             | `image_providers::{openai, google}`                               |

Core selects the supported providers and custom OpenAI- or Anthropic-compatible endpoints through these native wire families. A compatible route does not register another built-in provider. Localhost and remote custom endpoints use the same explicit endpoint and authentication contracts.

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

Direct Responses and Codex send recognized GPT-6 `-fast` models under their base ID with the priority tier unless the request sets a tier explicitly. GPT-6.2 Sol and Astra accept `configuration_update` items for supported effort levels on direct Responses in standard reasoning mode, including fast and ultrafast service tiers. Pro reasoning mode and OpenRouter do not use these updates.

OpenRouter Responses rejects `store:true` and `previous_response_id`, preserves reasoning/usage and cache/session options, and emits top-level automatic cache control only for Anthropic model identities. It uses the shared error, transport, cancellation and redaction boundaries.

## Subscription routes

Codex binds resolved subscription credentials and optional account identity to its Responses endpoint. Claude Code takes an upstream `Account` owner for account resolution and normalized quota observations; Core owns credential generation, source fencing, managed login and refresh. Credentials and account metadata are not HTTP body overlays.

## Standalone images

`image::Request` supports OpenAI generation/edits and Google Gemini image generation/edits independently from Session LLM execution. Explicit model/request HTTP options share authentication precedence and redacted failures. OpenAI supports ordered URL/file-ID JSON references and byte-preserving multipart uploads with protected model/prompt/image/mask fields. Absent usage is not zero. Invalid JSON, base64 and response shapes fail visibly.

## Framing, cache and tools

SSE retains fragments across byte boundaries, rejects invalid UTF-8, supports LF, CRLF and CR, joins multiline data, and ignores empty data, comments and retry directives. Chat stops reading at `[DONE]` but still requires a finish reason; Responses requires a terminal response object. The executor gates local tool calls on a successful terminal result across protocols. WebSocket actors own connections and heartbeats; abnormal close or delayed heartbeat fails visibly.

Cache policy is independent of quota reads and diagnostics. Tool schemas are normalized before provider lowering; local tool dispatch preserves validation, cancellation and success/error results. A route never executes a Session tool loop or owns durable events.

## Checks

Run checks from the repository root through the Cargo gate. `tests/openai_providers.rs` covers native/compatible defaults and OpenRouter stateless/cache/reasoning contracts. `tests/anthropic_system_placement.rs` covers Anthropic mid-conversation system placement on the public and Claude Code wire. `tests/images.rs`, `image_options.rs` and `media_transport.rs` cover image rules and actual loopback HTTP/recorded request bytes. Dedicated OpenAI, Claude Code, Gemini, AI SDK and transport suites cover streaming, cache, quota, native wire, tool continuation and cancellation against loopback stand-ins. Fixtures are offline; these tests do not certify live subscription access.
