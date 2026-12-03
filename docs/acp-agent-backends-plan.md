# Execution contract for subscription providers

## Required boundary

YCoding selects the model and account, assembles each request, decides which capabilities it offers, and processes model output in the active Session. An inference-only provider must stop at a structured tool request and wait for YCoding to issue the next inference request. The provider must not dispatch its own tools, start children, rewrite the Session's context, or continue inference independently. The wire protocol need not resemble Responses.

A tool callback is a narrower contract: the downstream program suspends a tool call, YCoding executes or rejects it, and YCoding's runner decides whether to return the result. Once it receives the result, the program can run its own inference loop. Do not offer that route as an inference-only provider. Tool previews, plans, terminal updates and nested transcripts are not YCoding tool executions or child Sessions.

## Claude Agent SDK bridge contract

The approved Claude subscription integration accepts the OpenCode-style gated continuation boundary. Rust owns native tool dispatch, permissions and guardrails. It releases the exact result to the matching suspended tool call on the next YCoding Step. The SDK then issues the next inference inside the existing query; this is not a standalone caller-controlled Messages or Responses API. Anthropic approval for the Claude.ai integration has been confirmed by the product owner.

The bridge package is `apps/claude-agent-bridge` and requires Agent SDK 0.3.335 or later. Build it with `bun run --cwd apps/claude-agent-bridge build`; the executable is `apps/claude-agent-bridge/dist/ycoding-claude-agent-bridge`. The runtime must locate it through the absolute executable path in `YCODING_CLAUDE_AGENT_BRIDGE`, or `ycoding-claude-agent-bridge` on `PATH`. `YCODING_CLAUDE_EXECUTABLE` continues to select the installed Claude Code executable, and Claude Code 2.1.328 or later remains required.

Each named account uses its isolated `CLAUDE_CONFIG_DIR` and an isolated working directory. A missing or invalid profile fails closed: the bridge must not fall back to the ambient Claude profile or an API key. Supply the Session system prompt verbatim through the SDK's supported system-prompt option. Exclude filesystem settings, native tools and skills with SDK isolation controls; organization-managed policy still applies. YCoding's projected history remains authoritative; SDK conversation state is not a replacement for it.

The SDK can report usage events, but it does not establish full account quota APIs. Expose cache and usage values only when the provider reports them and the user opts in; do not estimate missing values or infer cache hits from query reuse. Do not promise provider resume, fork, cache persistence or account capabilities without a verified provider contract. The separate Anthropic API-key Messages route remains unchanged.

## Available interfaces

| Interface | Who controls execution? | Account boundary |
|---|---|---|
| Anthropic Messages with client tools | YCoding supplies the message history and tool definitions, consumes the stream and decides whether to send another request. | Claude Platform authentication. A Claude Code subscription login is not an API credential for this integration. |
| Claude Code via the Agent SDK, headless CLI or Claude Agent ACP | Claude Code runs the inner loop. The ACP route can override the system prompt, disable built-in tools and expose YCoding tools through MCP. The raw SDK stream supplies model output and call IDs, not a client-controlled next-inference operation. | The official CLI owns the selected subscription profile. Anthropic requires prior approval for third-party products offering Claude.ai sign-in or rate limits. Successful CLI authentication is not that approval. |
| Gemini API with client function calling | YCoding can supply the declarations, receive the function call and issue the next request with the result. | Google API-key or cloud-project authentication; this does not spend an Antigravity CLI subscription. |
| Antigravity CLI via ACP or headless streaming | `agy` runs the inner loop. Its ACP extension accepts appended instructions. Its permission requests and client MCP calls allow YCoding to gate its **own** executions. The CLI sandbox and an empty workspace are not proof that every native operation has been disabled. Headless structured output describes the final result; it does not transfer control over intervening calls. | The CLI owns the ambient login. The YCoding subscription route checks the reported tier and prohibits personal credit fallback. |
| Antigravity custom agents, hooks and SDK | Tool allowlists restrict the agent; hooks can gate actions. Neither establishes that the caller owns each inference. The documented custom agent allowlist retains `send_message`. | The SDK documents Gemini API keys and Vertex project credentials, not the CLI's Pro/Ultra entitlement for raw inference. |

## Harness responsibilities

| Capability | YCoding boundary | Limit of the subscription bridge |
|---|---|---|
| Context, instructions, Cue & Recall, Harness², memory and compaction | The Session runner builds the request from projected history and enabled resources; it owns retrieval, instruction changes, compaction checkpoints and adaptation. | A provider can keep its own context and run its own context management. Reusing a connection does not prove its internal context matches the Session. |
| Tool inventory, discovery, skills and subagents | Use the same permission-filtered tool registry as the native model routes, including code-mode discovery where configured. `skill` loads YCoding resources; `subagent` runs native preflight and launches a durable child under its configured route and family cap. | The model must make a matching MCP call. A downstream tool report, skill announcement or child ID alone cannot cause any of these actions. |
| Permissions, steering, cancellation and settlement | The runner checks the Session and call, applies permissions and guardrails, records the outcome and owns the next Step. Client disconnect does not transfer that authority. | Returning a result unblocks the original provider prompt. The next internal model request is not independently addressable. Instruction or steering changes cannot be assumed to reach a suspended inner loop. |
| Usage and cache | Attribute counters to the selected model and the reporting interval. Keep incremental and aggregate counters distinct. Retain compatible sessions and send only new input on follow-ups. | A session reuse assertion measures neither a provider cache hit nor a subscription charge. Prompt-wide totals do not establish current context occupancy; missing metrics cannot be inferred from text length or a subscription plan. |

A subscription qualifies for full ownership only with a supported, authorized interface that both excludes overlapping execution and exposes a caller-controlled result/continuation boundary. [Google's terms, section 6](https://antigravity.google/terms/), permit supported customization of the unmodified harness but prohibit using it as a raw model proxy for an external agent loop or inference backend. A Pro or Ultra login does not authorize that design. Do not extract CLI credentials, silently switch to an API account, or synthesize a continuation boundary by cancelling a prompt and replaying a tool result as user text.

References: [ACP tool call semantics](https://agentclientprotocol.com/protocol/tool-calls), [Claude Agent ACP](https://github.com/agentclientprotocol/claude-agent-acp), [Anthropic SDK comparison and authorization](https://platform.claude.com/docs/en/agent-sdk/overview), [Antigravity ACP](https://antigravity.google/docs/cli/acp/), [custom agent controls](https://antigravity.google/docs/build-plugins/), [Antigravity SDK authentication](https://antigravity.google/docs/sdk/overview/).
