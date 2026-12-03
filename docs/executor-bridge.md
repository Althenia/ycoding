---
type: Contract
title: Native executor bridge
description: Run executor operations against an authenticated local YCoding runtime.
status: draft
tags: [executor, native-client]
verified: []
generated: { by: ycoding, at: "2026-12-03T11:30:58Z" }
sources:
  - id: bridge
    resource: repo:///apps/client/src/executor.rs
    title: Rust executor contract
  - id: native
    resource: repo:///apps/client/src/executor/native.rs
    title: Native request and event mapping
  - id: codex
    resource: https://github.com/openai/codex/tree/d62166e0c83029d2be914c8debbaa9b9a2b37833/codex-rs/app-server-protocol/src/protocol
    title: Public Codex app-server protocol
  - id: dot
    resource: https://help.openai.com/en/articles/20001530-getting-started-with-your-dot
    title: OpenAI Dot setup
  - id: hosted-harness
    resource: https://developers.openai.com/api/docs/guides/agents-api/environments/self-hosted
    title: OpenAI Agents API self-hosted environments
  - id: cca
    resource: repo:///specs/dots-cca-executor.md
    title: Dots computer executor and RPC scoping
---

# Native executor bridge

`ycoding_client::executor::NativeExecutor` implements `Backend` and connects to an already running YCoding service using its local registration. The existing Rust client authenticates both health and the native MoQ connection and verifies the service identity. A contract digest mismatch is diagnostic; every request and response still goes through native wire validation. The bridge starts no runtime or subprocess, calls no model provider directly, and does not participate in account login, device enrollment, or registration with a remote service.[^bridge]

Each connection has an opaque `Fence`. Pass the fence for the connection that produced an operation. Reconnecting retires the old client and issues a new fence even when the backend process stays the same. An old fence fails before sending. Native scoping uses the same identity in the wire target and required request fields. The bridge does not infer permission to act from a message or an event.[^native]

## Operations

A supported client calls `Backend::execute`, `Backend::replay`, or `Backend::transient` and consumes `EventStream`. It can render command correlation, output, exit status, and file patches from `EventDetail` without decoding native event names. Snapshot replies include a typed checkpoint. Replies and event payloads retain the native lossless values, including bytes where applicable. An observed result is a read. An acknowledged result confirms the native operation answered. An admitted prompt is a durable input receipt, not a started or completed turn.[^bridge]

| Use | Native operation |
| --- | --- |
| Find known working directories | `project.inventory`. It reports recorded locations. `workspace.list` is not available to the local client role. |
| List, create, open, and read session history | `session.list`, `session.create`, `session.snapshot`, `session.get`, and `session.messages`. Opening a snapshot never wakes execution. Keep the original placement, search and sort when following a session-list cursor. |
| Read the model catalog and select a model | `model.list` at an explicit location and `session.switchModel` with an explicit provider/model reference. Native model switching may interrupt execution or compact history. |
| Admit input, steer an unconsumed input, and interrupt a session | `session.prompt` with a caller-supplied input ID, `session.pending.steer`, and `session.interrupt`. A session interruption can be a no-op when idle. |
| Read command output, changes, and attachments | `shell.output` uses a location, command ID and byte cursor; file changes come from `session.fileChange.list`, with completed structured file-tool receipts from `session.capturedInputs` as a fallback when the list is empty; `session.attachment.read` returns bytes and metadata for a managed attachment referenced by the session. |
| Read and settle decisions | Use the native permission, guardrail, question, form, review and direct-child APIs with the exact owner and request ID. No implicit or blanket approval is issued. |
| Read and control direct subagents | Native parent-scoped list, launch, message, answer, cancel and resume. Launch requires the existing parent assistant message and tool-call IDs. |

## Events and recovery

Open `replay` with a session ID and an optional `Checkpoint` containing the authenticated source, session ID and last delivered durable position. Without a checkpoint, replay returns retained history; with a checkpoint derived from a snapshot, it returns only newer items and the synchronization marker. Set `follow` to receive subsequent durable events. A different source or session requires a fresh snapshot. Gaps and interrupted streams return errors. Reconnect does not resubmit operations or automatically restart streams.[^bridge]

Open `transient` for session-scoped live updates such as text deltas, command progress and active decision notifications. It consumes the authenticated `server.connected` event but discards durable records from the public feed: take those from `replay`. Permission cancellation is a live event scoped to the Session that owns the request. Transient updates have no cursor and cannot be recovered. On disconnect, re-read the canonical transcript and open decisions rather than treating the old transient view as current.[^native]

`Unsent` and `StaleConnection` report an unsent request. `Unknown` and `DeadlineUnknown` mean the caller cannot determine whether the operation took effect. A server refusal retains its type and payload without printing the payload. Reconcile an unknown creation by its requested session ID, a prompt by its input ID in pending inputs and history, and a decision by the exact open request or review item. Never replay an uncertain mutation automatically.[^bridge]

## Local app-server

`native-executor` implements the Codex app-server wire protocol for a local YCoding workspace. It exchanges newline-delimited JSON-RPC messages without a `jsonrpc` header. The client sends `initialize`, reads its response, then sends `initialized`. The server identifies itself as YCoding. It does not run Codex, start a second backend, or use a model to translate commands.

Run it against the registration for the matching YCoding runtime build:

```sh
cargo run --offline --locked -p native-executor -- \
  --registration "$REGISTRATION" --workspace "$PWD" --listen stdio://
```

On Unix, use `--listen "unix://$PRIVATE_DIR/ycoding.sock"` to serve multiple local connections. Choose an existing directory owned by your account with mode `0700`, and a socket name that does not exist. The server checks the peer UID. A client that supports Unix app-server connections can attach to that path; `codex app-server proxy --sock "$PRIVATE_DIR/ycoding.sock"` carries the same protocol on standard input and output. No network listener is exposed.

Use `thread/start` to create a Session, `thread/resume` to subscribe to an existing one, and `turn/start` for text input. `turn/steer` and `turn/interrupt` require the exact current turn ID. Closing the connection or unsubscribing drops delivery, not the Session. Resume reconstructs the view from retained native events and the projected transcript without resending a prompt. `ycoding/artifact/read` accepts only a subscribed `threadId` and a referenced managed attachment `digest`.

Subagent activity comes from durable task records. Clients can list managed children with `sourceKinds: ["subAgentThreadSpawn"]` and `parentThreadId` or `ancestorThreadId`, then open the exact child thread. The child view reports its parent, agent, and durable title. The app-server identifies ordinary roots as `appServer`. Its `cliVersion` is the YCoding adapter version. It uses the Session’s selected provider or the workspace default; without either it cannot return the required provider field. It exposes only provider-designated reasoning summaries.

Single-answer Questions and managed-child questions with an exact live turn use `item/tool/requestUserInput`. A reply settles only the still-current decision on that turn. Closing the card does not answer it. Closed multiple-choice Questions and other typed decisions use `mcpServer/elicitation/request` where the form can represent the response. If a Question needs unrestricted multiple answers or has no exact live turn for a required card, it stays pending for a client that can present it.

On attach, the app-server reads open decisions from the owning Session and processes live updates already queued before publishing cards. An exact settlement in that batch suppresses the unpublished card; a later settlement resolves the published card. Retained history can close a matching card but does not populate the bounded live settlement cache.

`mcpServerStatus/list` and `mcpServer/tool/call` operate on an attached, bound Session in the local app-server. They do not expose YCoding's MCP tools to hosted Dots. Both require `threadId`. The server checks the recorded Location and project; `cwd` and `environmentId` cannot select an MCP authority. For a tool call, either spelling of `_meta.thread_id` or `_meta.threadId` must agree with `threadId` if present. The app-server does not forward renderer metadata to the upstream MCP server.

Discovery accepts `serverName`, `connectorId`, `detail` (`full` or `toolsAndAuthOnly`), an opaque `cursor`, and a `limit` from 1 to 100. `connectorId` filters tool metadata and leaves server rows in place even when none of their tools match. The result contains `data` and `nextCursor`; each server includes `tools`, `resources`, `resourceTemplates`, and authentication and runtime status. The HTTP origin excludes user information, path, query, and fragment. Discovery returns neither configured headers nor credentials. `toolsAndAuthOnly` does not read resource inventories. `tools` contains only configured MCP registrations visible to the Session's selected agent, capabilities, and effective permissions. Built-ins and plugin-defined non-MCP tools do not appear in this catalog. Discovery neither asks for permission nor runs a tool.

A direct call accepts the exact `server` and `tool` names and validates `arguments` against the tool's advertised input schema before policy review. Like direct turn input, it requires an idle root Session with no staged revert. A child Session can list its catalog but cannot make direct calls. The caller can answer a pending permission or guardrail review on the same connection. A Session move cancels a call awaiting review. After review, dispatch rechecks the stored placement and holds it through the upstream call. A direct invocation has no assistant message or turn. The result carries MCP `content`, and `structuredContent`, `isError`, or `_meta` when the upstream result includes them. A declined review, unavailable tool, or transport failure returns an error, not an empty result.

To cancel a pending direct request, send `$/cancelRequest` with its JSON-RPC `id`. Unsubscribing, archiving from the app-server, or closing the connection also cancels its pending calls. Cancellation can stop a pending review, but it cannot undo an upstream operation that already started. The adapter does not retry an uncertain call.

The server rejects unsupported operations and settings rather than silently ignoring a requested sandbox or approval policy. It supplies no ChatGPT account or cloud enrollment. A working local protocol connection does not establish that a cloud Dot thread or a particular desktop build has selected that connection.

## Client-side Codex decoder

`executor::codex` accepts the published app-server parameter and notification shapes for its mapped subset. It does not present an app-server transport or synthesize Codex thread or turn records. `thread/start` requires an explicit local `cwd`; a model override requires both `model` and `modelProvider`. `thread/list` translates a single directory filter to the native session inventory; ordering and archival visibility are native. Project and direct-parent filters belong to the native API. `thread/read` without turns and `thread/resume` with `excludeTurns: true` read native metadata. Use `Operation::ResumeSession` for a native snapshot. A resume that requests Codex turns is unsupported. Bind `model/list` to a local workspace with `decode_model_list`. `turn/start` maps one plain-text input with a stable `clientUserMessageId` to prompt admission. This does not construct a `TurnStartResponse`. The bridge cannot supply the public `initialize`, `ThreadStartResponse`, or `ThreadResumeResponse` contracts, which require Codex-specific state such as its home directory, approval policy, and sandbox. The adapter translates inputs and preserves real notification coordinates; its replies remain native.[^codex]

Codex `turn/steer` and `turn/interrupt` require an exact active turn ID; native input steering and session interruption cannot provide that precondition and are explicitly unsupported through the Codex decoder. Codex turn/item history selectors, unsupported settings and request fields return `Unsupported`. The command approval decoder accepts only one-time accept or decline for a caller-supplied native permission ID. It does not map a Codex item ID to native approval authority. Incoming Codex notifications retain their real thread, turn and item coordinates; native events carry no fabricated Codex coordinates.[^codex]

## Dot integration

To grant a ChatGPT Dot access to this computer, use **Allow access** in YCoding Desktop or `/dots`. This attaches YCoding’s Dots computer executor, not the local thread-and-turn app-server. The bridge itself does not register a Dot executor. The public Dot setup guide documents desktop-managed local computers, Codex cloud environments, and connected plugins. The Agents API documents self-hosted environments under the OpenAI-hosted harness. Neither source documents selecting a third-party app server as the owner of a Dot thread. Support for that integration is unverified.[^dot][^hosted-harness]

The Dots computer executor does not publish a Session’s YCoding tools as an MCP server. Its environment configuration read carries a working directory and selected configuration keys, not a thread identity. Its HTTP request carries no per-request thread identity. Attribution comes from the connection: if exactly one thread is bound, the request is attributed to it; otherwise the request is unattributed. Neither a working directory nor this connection attribution identifies the exact Session for a hosted MCP request.[^cca]

## Verification

Run these from the repository root. The app-server checks use synthetic Sessions; the native app-server integration target connects the adapter to a local test runtime.

```sh
cargo test --offline --locked -p native-executor --test transport --test process --test lifecycle --test projection --test decisions
cargo test --offline --locked -p native-executor --test native_app_server -- --exact reconnect_attaches_a_thread_and_rehydrates_all_structured_conversation_pages
cargo test --offline --locked -p native-executor --test native_app_server direct_mcp
cargo test --offline --locked -p ycoding-client --test executor_contract --test executor_native --example executor_reference
cargo test --offline --locked -p ycoding-client --lib executor::native::tests::retained_native_patch_projects_to_an_expandable_file_change -- --exact
```

To check a running backend, pass the local service registration path to the reference client. With only that argument, it verifies authentication and closes the connection. Supply a fresh empty directory that the runtime can record to create one isolated session and check its listing, history, workspace model catalog, live feed setup, replay and reconnect. The reference does not submit prompts, execute commands or delete the session. It checks native interruption only on that idle reference session. A repeated run reuses the matching reference session it finds in the directory.

```sh
cargo run --offline --locked -p ycoding-client --example executor_reference -- /path/to/service.json /path/to/empty-test-directory
```

Pass `--view SESSION_ID` to list numbered command and file-change records. Add `--expand ROW` to show the selected command's output and exit or the selected file's patch. The view reads that session without submitting input; it can display private content, so use only an authorized session in a private terminal.

Pass `--audit SESSION_ID ...` instead of a directory to read only the given sessions. Audit mode prints aggregate event and item counts, including command records with correlated output and exit status where retained. The view prefers durable patch rows, then the native file-change list. If both are empty, it uses completed `edit`, `patch`, or `write` results with recorded unified hunks and omits duplicate file patches. It never reads the working tree or interprets a tool request as an applied change. The audit counts visible file-change rows without printing them. It prints no event bodies, paths, prompts, or command lines. Use it only for sessions whose history you are authorized to read.

[^dot]: [OpenAI Dot setup](https://help.openai.com/en/articles/20001530-getting-started-with-your-dot)
[^hosted-harness]: [OpenAI Agents API self-hosted environments](https://developers.openai.com/api/docs/guides/agents-api/environments/self-hosted)
[^cca]: [CCA executor contract](../specs/dots-cca-executor.md), [`wire_env.rs`](../apps/runtime/src/dots/carrier/executor_rpc/wire_env.rs), and [`wire_http.rs`](../apps/runtime/src/dots/carrier/executor_rpc/wire_http.rs)
[^bridge]: [`executor.rs`](../apps/client/src/executor.rs)
[^native]: [`executor/native.rs`](../apps/client/src/executor/native.rs)
[^codex]: [Official Codex app-server protocol](https://github.com/openai/codex/tree/d62166e0c83029d2be914c8debbaa9b9a2b37833/codex-rs/app-server-protocol/src/protocol) and [`executor/codex.rs`](../apps/client/src/executor/codex.rs)
