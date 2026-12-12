# Plugin MCP domain

Process extensions reach the current Location's existing MCP registry through the `mcp` capability family of the extension protocol; the TypeScript plugin SDK (`@ycoding-ai/plugin`) with its Effect and Promise contexts is not part of this workspace, so this page specifies the host operations in [`protocol/ycoding/extension/v6/extension.proto`](../protocol/ycoding/extension/v6/extension.proto) (`McpServers`, `McpTools`, `McpReadResource`, `McpCallTool`) and their handlers in [`apps/core/src/extension/families.rs`](../apps/core/src/extension/families.rs), which delegate to the MCP `Service` in [`apps/core/src/resources/mcp/service.rs`](../apps/core/src/resources/mcp/service.rs).

| Host operation                           | Boundary                                                                                                                                                                              |
| ---------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `McpServers {}`                          | An array of `{name, status}` for each configured server the caller may use.                                                                                                           |
| `McpTools {}`                            | An array of `{server, codemode?, definition}` for each tool of an authorized server; `definition` is the server's tool definition, and no authority is inferred from its metadata.    |
| `McpReadResource {server, uri}`          | The resource value with `server` and `uri` added, or `null` when the server is not connected or advertises no resources.                                                              |
| `McpCallTool {server, name, args}`       | `{isError, content, structured?}`, where `content` entries are `{type:"text", text}` or `{type:"media", data, mimeType}`; opaque arguments and structured output remain untrusted.   |

## Authority and limits

A process extension holds an `mcp` grant in its configuration: `{"family":"mcp","scopes":[<server names>],"action":<action>,"resources":[<resources>]}`. Each operation checks that the target server is in `scopes`, then asserts and reserves the grant's `action` and `resources` through the policy of the invocation that owns the call. A server outside the scope, a denied permission, and a call with no owning invocation fail with `REJECTED`. `McpServers` and `McpTools` omit servers whose authorization fails instead of reporting them. A trusted configured plugin, hosted through a `ParentHandle`, skips the policy check and may name any server (`grant` and `authorize` in `families.rs`).

A host with no MCP service rejects every operation without closing the extension generation. A service error, or a result that cannot fit one protocol frame, fails with `EXECUTION_FAILED` and leaves the generation serving. At most eight host calls run at once per generation; the ninth is rejected. An unowned, relabelled, duplicate, or stale host call closes and revokes the generation (`apps/core/src/extension/supervisor.rs`). Cancelling the parent invocation cancels its nested MCP calls and drops their replies.

These operations are runtime-plugin capabilities, not a model-visible tool. The family adds no registry, OAuth flow, network transport, or server mutation operation.

## Meeting consumer

Meeting reaches the same `Service` through the `Mcp` trait and its `ServiceMcp` implementation in [`apps/core/src/meeting/intelligence.rs`](../apps/core/src/meeting/intelligence.rs). The TypeScript Meeting plugin in [`extensions/meeting/src/plugin.ts`](../extensions/meeting/src/plugin.ts) passes the SDK's `context.mcp` to its runtime. [Meeting intelligence](../docs/meeting-intelligence.md#mcp-knowledge-contract) specifies the explicit search, read, and write bindings, the tool-free analysis Session, and the review, revision, and read-back checks on canonical writes.

## Verification

[`apps/core/tests/extension_mcp.rs`](../apps/core/tests/extension_mcp.rs) covers granted calls inside their server scope, hidden servers under a denied permission, a missing host service, unowned, duplicate and stale host calls, nested cancellation, the eight-call limit, oversized results, and loading `mcp` grants as a family. [`apps/core/tests/meeting_mcp.rs`](../apps/core/tests/meeting_mcp.rs) drives the MCP service through Meeting retrieval, review, and revision-aware writes over a real loopback transport. The workspace has no test for Effect or Promise plugin contexts.
