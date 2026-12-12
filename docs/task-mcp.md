# Task MCP gateway

The `ycoding` executable built from this workspace has no `mcp serve` command (`ycoding mcp serve` fails with `Unexpected argument: serve`), and no OAuth-protected task gateway exists in this workspace. What exists is the runtime's local MCP endpoint, `POST /mcp`, and the `ycoding mcp` stdio bridge that forwards to it (`apps/runtime/src/server.rs:188`, `apps/tui/src/mcp_stdio.rs:13`). The task, status, result and interaction tools (`start_task`, `get_status`, `list_interactions`, `respond_interaction`) are specified in [`specs/task-mcp.md`](../specs/task-mcp.md) and have no implementation in `apps`.

## Local MCP endpoint

`POST /mcp` is one of the runtime's eight HTTP routes. It requires the runtime's local credential: HTTP Basic authentication with the username `ycoding` and the runtime password (`apps/runtime/src/server.rs:810`, `apps/runtime/src/auth.rs:6`). A missing or wrong credential returns 401 with `{"_tag":"UnauthorizedError","message":"Authentication required"}` (`apps/runtime/src/server.rs:831`). A managed runtime that is still starting or has failed returns 503.

The request body is one UTF-8 JSON-RPC message. The endpoint returns 200 with the JSON-RPC reply, or 202 with no body for a message that needs no reply, and answers a body that is not UTF-8 with a JSON-RPC parse error (`apps/runtime/src/server.rs:843`). It serves the `ycoding_app` tool catalog of the native Dots executor: the same operation-backed controls and explicit Session tool discovery and invocation described in [Dot integration](./executor-bridge.md#dot-integration) (`apps/runtime/src/connector/mcp.rs:136`). Every call keeps the selected Session's agent, Location, permissions, guardrails and ownership rules.

## `ycoding mcp`

```sh
ycoding mcp [--stdio] [--server <url> | --standalone]
```

The command resolves a runtime the way the terminal does (the managed service by default, an explicit `--server` origin, or a private runtime with `--standalone`) and bridges standard input to `POST /mcp`. It reads one JSON-RPC message per line, posts it with the runtime's Basic credential, and writes each reply to standard output as one line. A 202 produces no output. A non-200 status or a transport failure becomes a JSON-RPC error with code `-32001` when the request has an `id`. The bridge speaks plain `http` only, so `--server` must name an `http://` origin (`apps/tui/src/mcp_stdio.rs:59`, `apps/tui/src/mcp_stdio.rs:129`, `apps/tui/src/mcp_stdio.rs:153`, `apps/tui/src/mcp_stdio.rs:194`).

Use the bridge to attach an MCP client that speaks stdio to a local runtime. It adds no remote listener, OAuth issuer or tunnel. A client that must reach a runtime from another machine has no supported path through this endpoint.
