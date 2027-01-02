# AI crate guide

`ycoding-ai` lowers a resolved request to one provider's wire format and settles the incremental response into typed events. It must never become a Session runner, a credential store, a configuration reader or a provider catalog.

## Owns

- Provider-native request lowering, transports (HTTP/SSE, WebSocket, child process, language attempt), framing and stream settlement.
- Cache placement (`src/cache.rs`), reasoning-effort mapping (`src/effort.rs`), tool-schema normalization, provider error classification and standalone image requests.

Core resolves the model, credential and account and drives the Step loop (`apps/core/src/resources/model/route.rs` builds the `Route`; `apps/core/src/session/runner` calls `Executor::stream`). [Who performs inference and who runs tools](../../docs/architecture.md#who-performs-inference-and-who-runs-tools) states the boundary; the [README](./README.md) lists the routes.

## Layout

| Path | Responsibility |
| --- | --- |
| `src/route.rs`, `src/llm.rs`, `src/tool.rs` | `Route`, `Protocol`, `Executor` (per-core thread-local `cyper::Client` via `Executor::default_http()`), request and event types, tool descriptors. |
| `src/providers.rs`, `src/auth.rs` | Provider configs and explicit authentication handles. |
| `src/openai_responses.rs`, `openai_chat.rs`, `openai_codex.rs` | OpenAI Responses, Chat and the Codex subscription backend. |
| `src/grok.rs`, `src/grok_schema.rs` | Grok subscription route over stateless xAI Responses: bearer auth, documented wire fields only, WebSocket with SSE fallback before send, and Grok-only outgoing tool-schema projection and final-boundary audit. |
| `src/codex_images.rs` | ChatGPT subscription Images requests, ordered inline references, bounded responses and failure categories. Keep this separate from the API-key adapter and Responses tool results. |
| `src/anthropic.rs`, `src/claude_code.rs` | Anthropic Messages and the Claude Code identity. |
| `src/gemini*.rs`, `src/google*.rs` | Gemini and Google Images routes. |
| `src/framing.rs`, `src/websocket.rs` | SSE framing and `compio-ws` WebSocket actors. |
| `src/voice.rs`, `src/voice/` | Full-duplex conversational audio, native Gemini Live and OpenAI Realtime WebSockets, and typed tool proposals and results. `voice/live.rs` adapts the same protocols to tool-free Meeting audio, not Session commands. |
| `tests/` | One target per file, offline loopback stand-ins, fixtures under `tests/fixtures/`. |

## Rules

- The only workspace dependency is `ycoding-schema` (`python3 script/rust-workspace-check.py` enforces it). Async I/O uses `compio`, `cyper`, `compio-ws`, and runtime-neutral sync primitives (`futures-channel`, `maitake-sync`, `async-channel`), with no direct `tokio` or `reqwest` dependencies.
- A route reads no ambient configuration or environment variables; callers pass `auth::Credential`, base URL and defaults. Resolution order is route defaults, model defaults, request overrides, and protocol-owned body fields cannot be overlaid.
- A physical attempt is one `Executor::stream` call and reports attempt `1`. SSE retry directives and failed body reads do not reconnect; Core owns retries and Step settlement. An interrupted, truncated or refused turn must not release a local tool call.
- `voice::connect` is a separate, explicitly configured conversation socket. Do not turn it into a Step, a dictation route, a tool executor, or a retry/resumption path. Never persist or log voice payloads or raw provider errors. Verify both native paths with `cargo test --locked -p ycoding-ai --test voice_contract --test voice_gemini --test voice_openai`.
- Prefix stability is a wire invariant. On the same model, account and instruction epoch, a later request keeps earlier serialized input, system instructions, tool definitions and cache key unchanged. Codex HTTP turn state is keyed by cache key, account and the last of `Request::current_input_ids` (the latest actual user prompt, set by the runner); a request without one neither stores nor sends turn state. [Provider efficiency](../../docs/provider-efficiency.md) lists per-route placement.
- Root [provider rules](../../AGENTS.md#providers-and-usage) apply here: native-client identity stays in its provider module, and absent telemetry stays absent.

## Changing it

1. Write the failing loopback or recorded-fixture test first in `tests/<route>.rs`; fake only the network peer.
2. A prefix, tool-definition or encoding change extends the route's wire test with the real transition and `apps/core/tests/prompt_prefix_stability.rs` when history assembly is involved. Compare consecutive requests' serialized prefix, system, tools and cache key, and test turn-state affinity separately.
3. A new `tests/*.rs` file needs no registration (`autotests` is on); support code goes in a subdirectory included with `#[path]`, as `tests/provider_contract.rs` does.
4. Update `README.md`, [provider efficiency](../../docs/provider-efficiency.md) and `docs/configuration.md` for user-visible route or identity changes, and Core's lowering when a package or credential kind changes.

## Checks

The CI gate for provider prefixes (`.github/workflows/test.yml`, step "Check provider prompt prefixes"):

```sh
cargo test --locked --release -p ycoding-ai --test openai_codex --test cache_and_request -- codex_prefix_and_turn_state_follow_distinct_boundaries public_responses_keeps_early_wire_breakpoints_when_recall_changes volatile_system_text_stays_after_the_encoded_cache_prefix_on_kept_routes --exact
```

```sh
cargo test --locked -p ycoding-ai --test <file>   # openai_providers, claude_code, gemini, images, http_transport, websocket_transport ...
cargo test --locked -p ycoding-ai --test live --test voice_contract --test voice_gemini --test voice_openai
cargo test --locked -p ycoding-core --lib meeting::participant::tests::participant_paces_public_voice_and_keeps_work_and_reconnects_private -- --exact
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-ai --all-targets -- -D warnings
python3 script/rust-workspace-check.py   # only when dependencies or test layout change
```

Fixtures are offline and do not certify live subscription access.
