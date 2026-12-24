---
type: Contract
title: Native executor bridge
description: Run executor operations against an authenticated local YCoding runtime.
status: draft
tags: [executor, native-client]
verified: []
generated: { by: ycoding, at: "2026-12-03T12:50:23Z" }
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
  - id: chatgpt-mcp
    resource: https://developers.openai.com/api/docs/guides/custom-mcp-server
    title: Add a custom MCP server to ChatGPT
  - id: chatgpt-events
    resource: https://developers.openai.com/plugins/build/mcp-events
    title: MCP Events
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

The release archives contain `ycoding-native`, `ycoding-runtime`, the Chrome extension and the Interaction app, and no `native-executor` binary (`.github/workflows/release.yml:470`, `script/release-archive.ts:60`), so the app-server runs from a source build. It reads `--registration`, `--workspace` and `--listen` only (`apps/native-executor/src/main.rs:8`). Run it against the registration for the matching YCoding runtime build:

```sh
cargo run --offline --locked -p native-executor -- \
  --registration "$REGISTRATION" --workspace "$PWD" --listen stdio://
```

On Unix, use `--listen "unix://$PRIVATE_DIR/ycoding.sock"` to serve multiple local connections. Choose an existing directory owned by your account with mode `0700`, and a socket name that does not exist. The server checks the peer UID. A client that supports Unix app-server connections can attach to that path; `codex app-server proxy --sock "$PRIVATE_DIR/ycoding.sock"` carries the same protocol on standard input and output. No network listener is exposed.

Use `thread/start` to create a Session, `thread/resume` to subscribe to an existing one, and `turn/start` for text input. `turn/steer` and `turn/interrupt` require the exact current turn ID. Closing the connection or unsubscribing drops delivery, not the Session. A Session that moves out of the app-server’s workspace reports `thread/status/changed` with `notLoaded` and stops delivering updates for that thread; other attached threads stay connected. Resume reconstructs the view from retained native events and the projected transcript without resending a prompt. The app-server uses dedicated Session live and replay tracks when negotiated, including [bounded event fragmentation](../specs/moq-transport.md#large-event-records). It does not attach a thread if its required replay ends without a synchronization watermark. If retention has removed the event that tied an assistant step to its input, that step appears separately rather than being assigned to a turn without evidence. `ycoding/artifact/read` accepts only a subscribed `threadId` and a referenced managed attachment `digest`.

Subagent activity comes from durable task records. Clients can list managed children with `sourceKinds: ["subAgentThreadSpawn"]` and `parentThreadId` or `ancestorThreadId`, then open the exact child thread. The child view reports its parent, agent, and durable title. The app-server identifies ordinary roots as `appServer`. Its `cliVersion` is the YCoding adapter version. It uses the Session’s selected provider or the workspace default; without either it cannot return the required provider field. It exposes only provider-designated reasoning summaries. The app-server model picker lists enabled models only when native settings supply the required default reasoning effort. An enabled model can still be selected explicitly by provider and model ID when the picker cannot represent it.

Single-answer Questions and managed-child questions with an exact live turn use `item/tool/requestUserInput`. A reply settles only the still-current decision on that turn. Closing the card does not answer it. Closed multiple-choice Questions and other typed decisions use `mcpServer/elicitation/request` where the form can represent the response. If a Question needs unrestricted multiple answers or has no exact live turn for a required card, it stays pending for a client that can present it.

Successful dynamic tool calls return typed content when present. If the result contains only structured output, the app-server presents the object as JSON text. Live items and retained history use the same format. File-change items require a recorded patch. The built-in `write` tool reports success but does not return a patch; a successful `edit` can return both.

On attach, the app-server reads open decisions from the owning Session and processes live updates already queued before publishing cards. An exact settlement in that batch suppresses the unpublished card; a later settlement resolves the published card. Retained history can close a matching card but does not populate the bounded live settlement cache. If a dispatched decision becomes invisible, the connection closes its card but does not offer the same decision again while the outcome is unknown. An exact settlement or an authoritative inventory that confirms absence clears that uncertainty.

`mcpServerStatus/list` and `mcpServer/tool/call` operate on an attached, bound Session in the local app-server. They do not expose YCoding's MCP tools to hosted Dots. Both require `threadId`. The server checks the recorded Location and project; `cwd` and `environmentId` cannot select an MCP authority. For a tool call, either spelling of `_meta.thread_id` or `_meta.threadId` must agree with `threadId` if present. The app-server does not forward renderer metadata to the upstream MCP server.

Discovery accepts `serverName`, `connectorId`, `detail` (`full` or `toolsAndAuthOnly`), an opaque `cursor`, and a `limit` from 1 to 100. `connectorId` filters tool metadata and leaves server rows in place even when none of their tools match. The result contains `data` and `nextCursor`; each server includes `tools`, `resources`, `resourceTemplates`, and authentication and runtime status. The HTTP origin excludes user information, path, query, and fragment. Discovery returns neither configured headers nor credentials. `toolsAndAuthOnly` does not read resource inventories. `tools` contains only configured MCP registrations visible to the Session's selected agent, capabilities, and effective permissions. Built-ins and plugin-defined non-MCP tools do not appear in this catalog. Discovery neither asks for permission nor runs a tool.

A direct call accepts the exact `server` and `tool` names and validates `arguments` against the tool's advertised input schema before policy review. Like direct turn input, it requires an idle root Session with no staged revert. A child Session can list its catalog but cannot make direct calls. The caller can answer a pending permission or guardrail review on the same connection. A Session move cancels a call awaiting review. After review, dispatch rechecks the stored placement and holds it through the upstream call. A direct invocation has no assistant message or turn. The result carries MCP `content`, and `structuredContent`, `isError`, or `_meta` when the upstream result includes them. A declined review, unavailable tool, or transport failure returns an error, not an empty result.

To cancel a pending direct request, send `$/cancelRequest` with its JSON-RPC `id`. Unsubscribing, archiving from the app-server, or closing the connection also cancels its pending calls. Cancellation can stop a pending review, but it cannot undo an upstream operation that already started. The adapter does not retry an uncertain call.

The server rejects unsupported operations and settings rather than silently ignoring a requested sandbox or approval policy. It supplies no ChatGPT account or cloud enrollment. A working local protocol connection does not establish that a cloud Dot thread or a particular desktop build has selected that connection.

## Client-side Codex decoder

`executor::codex` accepts the published app-server parameter and notification shapes for its mapped subset. It does not present an app-server transport or synthesize Codex thread or turn records. `thread/start` requires an explicit local `cwd`; a model override requires both `model` and `modelProvider`. `thread/list` translates a single directory filter to the native session inventory; ordering and archival visibility are native. Project and direct-parent filters belong to the native API. `thread/read` without turns and `thread/resume` with `excludeTurns: true` read native metadata. Use `Operation::ResumeSession` for a native snapshot. A resume that requests Codex turns is unsupported. Bind `model/list` to a local workspace with `decode_model_list`. `turn/start` maps one plain-text input with a stable `clientUserMessageId` to prompt admission. This does not construct a `TurnStartResponse`. The bridge cannot supply the public `initialize`, `ThreadStartResponse`, or `ThreadResumeResponse` contracts, which require Codex-specific state such as its home directory, approval policy, and sandbox. The adapter translates inputs and preserves real notification coordinates; its replies remain native.[^codex]

Codex `turn/steer` and `turn/interrupt` require an exact active turn ID; native input steering and session interruption cannot provide that precondition and are explicitly unsupported through the Codex decoder. Codex turn/item history selectors, unsupported settings and request fields return `Unsupported`. The command approval decoder accepts only one-time accept or decline for a caller-supplied native permission ID. It does not map a Codex item ID to native approval authority. Incoming Codex notifications retain their real thread, turn and item coordinates; native events carry no fabricated Codex coordinates.[^codex]

## Dot integration

The executor bounds outstanding recordings separately for operations, processes and denials. Scope close drains admitted work. A recording error fails close without replaying a tool or bypassing cleanup.

To grant a ChatGPT Dot access to this computer, use **Allow access** in YCoding Desktop or `/dots`. This attaches YCoding’s Dots computer executor, not the local thread-and-turn app-server. The bridge itself does not register a Dot executor. The public Dot setup guide documents desktop-managed local computers, Codex cloud environments, and connected plugins. The Agents API documents self-hosted environments under the OpenAI-hosted harness. Neither source documents selecting a third-party app server as the owner of a Dot thread. Support for that integration is unverified.[^dot][^hosted-harness]

The Dots executor publishes the private `ycoding_app` MCP server once, as the selected executor plugin `ycoding-app-tools@ycoding` at `<data>/dots/plugins/ycoding-app-tools`. Its `.mcp.json` registers `mcpServers.ycoding_app` through the stdio launcher `ycoding-dots-mcp --stdio`, which `process/start` intercepts in-process on the authenticated CCA connection without spawning a subprocess or opening a listener. `environmentConfig/read` returns only the ordinary executor-local configuration layers and does not create a competing top-level `mcp_servers.ycoding_app` entry. An ordinary executor without Dots authority cannot start the private launcher.[^cca]

The stdio transport speaks newline-delimited JSON-RPC 2.0 MCP (`initialize` for protocol revisions `2024-11-05` through `2026-07-28`, `notifications/initialized`, `notifications/cancelled`, `ping`, `logging/setLevel`, `server/discover`, `tools/list`, `tools/call`, and events) and advertises the MCP `logging` capability so `DotEventRouter` can push structured `notifications/message` events directly over the established stdio pipe, exposing tools under `mcp__ycoding_app__*`. The reserved in-process HTTP handler remains an implementation transport for authenticated executor calls and tests, but no executor-local configuration advertises it to the hosted MCP catalog. The shared global catalog contains operation-backed controls and explicit Session tool discovery and invocation. Root Sessions created through direct MCP carry `origin: "dots-executor"` and appear in normal YCoding session pickers with their `Dots` origin badge. A target Session selects its recorded Location, current agent, capabilities, and effective permissions. Location-specific extensions and configured MCP tools come from that Session's real tool registry. Cloud thread labels and working directories neither select authority nor create a source Session.[^cca][^tool-context]

An external tool call carries a caller-supplied application request ID independent of its JSON-RPC ID. A repeated application ID with the same target, tool, and input joins or reads the recorded invocation; conflicting reuse fails. Authorization is rechecked even when reading an existing result. Connection retirement cancels pending work. An operation dispatched before interruption or restart can have an unknown outcome; it is not executed again automatically. Cancellation cannot undo effects that already occurred.[^tool-context]

Session creation, prompt admission, wait, activity and transcript reads, steering, pending removal, interruption, fork, move, revert, todo updates, rename, archive, unarchive, removal, project listing, machine-wide and Session-scoped decisions (permissions, guardrails, questions, forms, reviews), and subagent controls use their native domain operations directly on Direct MCP without expanding the browser relay catalog. Repository inventory (`project_list`, `project_inventory`) is separate from the `project` tool's coordination groups and member ownership. `memory` and other eligible built-ins execute directly through their normal implementations via `session_tools_list` and `session_tool_call`, not through an extra model prompt. Prompt admission returns an admitted-input receipt, not proof of execution or work completion. In Dot mode, subscribe once with `events_subscribe` for push wakes and observe settlement and final replies through read controls (`session_snapshot`, `session_messages`, `session_message`, `session_family_activity`, `session_outstanding`, `session_log`); `session_wait` remains a standalone local fallback. Runner-only operations such as `task_complete` are not advertised as standalone external tools.[^tool-context]

The connection's current Dots account, access revision, and lifetime authorize the interface; every Session target must also remain eligible. Turning access Off revokes pending authority without undoing completed effects or withdrawing already-admitted prompts. Tool permissions, guardrails, and Project roles still apply. Private account and credential fields stay inside trusted authority; public source records identify the external invocation. Tool text and MCP metadata cannot grant approval.[^cca][^tool-context]

The advertised `ycoding-app-tools@ycoding` plugin capability root contains `.codex-plugin/plugin.json`, `.mcp.json` enabling `mcpServers.ycoding_app` over the in-process intercepted stdio launcher, and its marker executable, while `ycoding-dots-skills` carries the `session-operator` skill. The selected plugin needs no external runtime, shared socket, Secure MCP Tunnel, or duplicate executor-local MCP entry. Root and child Dot threads use the authenticated executor connection rather than claiming a YCoding assistant identity.[^cca][^desktop-app-tools]

The endpoint advertises MCP Events and supports protocol-level `events/list`, `events/subscribe`, and `events/unsubscribe` for eligible target Sessions and their families, alongside callable `mcp__ycoding_app__*` event tools (`events_list`, `events_subscribe`, `events_subscriptions`, `events_unsubscribe`, `events_wait`) backed by the server-owned `DotEventRouter`. `events_subscribe` supports established-MCP push (`delivery.mode: "mcp"`, emitting JSON-RPC `notifications/message` over the caller's open stdio MCP stream), verified Dot thread wake delivery (`deliveryMode: "dot_thread"`), and signed webhooks (`delivery.mode: "webhook"`). Non-root Dot targets are verified on the durable conversation socket (`thread/resume`) before `dot_thread` subscription succeeds; an explicit unresolvable thread ID fails immediately, while a `"current"` subscription over an established stdio MCP stream whose thread ID the durable push endpoint cannot resolve (such as an ephemeral Dot subagent) binds directly to `deliveryMode: "mcp"` without falling back to the root thread. Deliverable Dot thread wakes use `mode: "queue"` with `approvalPolicy: "on-request"` and `approvalsReviewer: "auto_review"` (Approve for me default permissions), mirror live `notifications/message` frames while the stdio MCP stream stays open, and queue behind an active turn (`turn already active for thread`) until `turn/completed` or `thread/status/changed` (`idle`) arrives. `events_wait` remains disabled for deliverable Dot threads and is allowed for standalone local clients or callers bound to an active `"mcp"` subscription. The default raw filter excludes `session.progress` but includes `session.status` (`idle` and `retry`, never `busy`). Idle reports execution cleanup, not completion. Each subscription reports a `receiver` (`dot_thread` with its `threadID`, or `mcp_connection`) and a `wake` capability: `dot_thread` wakes are admitted through the durable conversation socket, so `hostReceivedCount` counts admissions (`started`, `steered`, `duplicate`) and `recipientWakeCount` counts only `started`; `mcp` frames raise `transportSentCount` alone because no documented host capability confirms that a notification wakes an idle operator. `requireWake: true` fails with `wake.unsupported` instead of binding to `mcp`. Only a connection whose own thread is a listed Dot thread can target another thread, so an ephemeral subagent receives only its own events. A subscription bound to a connection retires when the connection closes, is listed and removed only on that connection, and a repeated route (same Session scope, events, profile and receiver) shares one subscription so each event wakes once. Wakes are short: a label, what changed, one next action and, for pending decisions, a `Ref` line with the exact Session, request or item IDs; MCP notifications carry per-event text with IDs, `presentation` and `advice` as structured data, and `events_wait` items add a one-line `summary`. When the project board is readable, unchanged board snapshots produce no notification. Subscriptions retire automatically when Dots access turns Off. Event delivery informs the Dot; it approves nothing and answers no decision.[^chatgpt-events]

The same `ycoding_app` catalog exposes Dot-thread Session and Project Master tools (`dot_session_ensure`, `project_promote_master`, `project_member_create`, `project_member_delete`), operational CLI/Dots/config/credential/integration tools (excluding local-only Dots consent operations), and standard MCP tool annotations (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint: false`). Outside the CCA executor, `ycoding-runtime` serves the same catalog at authenticated local `POST /mcp` (`LocalAuth` Basic Auth), `ycoding mcp` bridges stdio clients to that endpoint, and the provisioned `ycoding-dots-mcp` launcher falls back to `exec ycoding mcp`. YCoding's own Sessions also register the same `ycoding_app` catalog in-process under the `ycoding_app` code-mode namespace (excluded from external `session_tools_list` to avoid recursion) so Sessions invoke native controls directly without shelling out to the CLI.[^cca]

### Delegate work from a Dot

On a connected computer, a Dot with a host-supplied thread can call `mcp__ycoding_app__task_delegate` over the private stdio connection. This creates a separate YCoding Session, not a Codex cloud thread. The Dot remains the coordinator. YCoding runs the task with the Session's model and ordinary tool policies.

| Argument | Meaning |
| --- | --- |
| `requestID` | Stable ID for this task in the calling thread. Reuse it with unchanged arguments to retrieve the admission receipt. |
| `directory` | Existing absolute workspace directory on the connected computer. |
| `title`, `prompt` | Session title and initial instruction. |
| `model` | Optional `providerID/modelID`; omission uses normal Session selection. |
| `notify` | Optional; only `supervisor` is supported. |

The tool verifies that the caller can receive a thread wake before creating a Session. It registers the watch before admitting the prompt. A successful receipt contains `taskID`, `sessionID`, `inputID`, `status: "admitted"` and the delivery capability. The Dot can end its turn. A decision wake identifies the request; the normal typed decision tools still apply. On a result wake, read `session_messages` for that Session, or inspect `session_snapshot` on failure. A reply is not proof of verified completion. Follow-up work on the same Session uses `events_subscribe` and `session_prompt`.

The return route survives the launcher closing. On executor reconnection, YCoding checks outstanding routes against the original computer, account and access revision and reads stored Session outcomes. It does not repeat the prompt, resume interrupted work, redirect to a different Dot, or repeat a result send whose admission is unknown. A successful host admission does not prove the Dot read the result.

### Dot thread wake profiles

`events_subscribe` accepts a `profile` for Dot thread delivery. The `events` filter and Session scope select candidate events. The profile determines which candidates start a turn. It does not filter the mirrored MCP frames, `events_wait` results or webhook deliveries.

| Profile | What wakes the thread |
| --- | --- |
| `supervisor` (default) | Open questions, forms, permissions, guardrail decisions and reviews, including in-scope child decisions; board decisions; failures, interruptions, stalled or exhausted goals and verified work on watched Sessions. Ordinary final replies require a direct Session watch. |
| `decisions` | Only the decision requests above. |
| `milestones` | Supervisor wakes plus child task outcomes and board milestones. Select `session.task.updated` or `coordination.updated` in `events` to narrow the watch. |
| `verbose` | Each matching event, including execution success, idle, retries, resolved decisions and task activity. Includes `session.progress` unless a nonempty event filter is supplied. |

A machine-wide supervisor watches root outcomes. Naming a `sessionID` watches that Session's outcomes directly. `includeDescendants` defaults to true so the supervisor can handle a child's question without waking for its routine progress or completion. A `session.work.completed` receipt establishes verified work. Execution success alone does not. A directly watched execution can instead produce a **reply available** wake after settlement if its final Step stopped with nonempty final text, no work receipt and no outstanding family work.

The router shares a bounded queue across subscriptions to the same thread. Results wait up to two seconds for related outcomes; urgent items bypass that wait. A busy thread retries on an idle signal or the retry timer, combining pending outcomes and checking decisions again before delivery. `events_subscriptions` reports `suppressedCount` for filtered or stale candidates and `coalescedCount` for outcomes folded into another wake. A combined send counts once against the leading subscription. These counts are not host receipts. When the router falls behind the event feed, it reads the Session events it missed from the change journal and pushes the asks that are still pending, so a subscribed thread is woken late rather than not at all. While a subscription exists, journal retirement waits for the router, by at most 65,536 changes.

### Desktop app tools

The shipped desktop stages an enabled `codex_app` MCP definition for its executor when the bundled app-tools plugin (`codex-app-tools`) is installed and enabled, and can also inject a loopback Streamable HTTP MCP endpoint (`POST /mcp`) for remote/durable threads (`enabled_tools` covering `create_thread`, `send_message_to_thread`, `handoff_thread`, `fork_thread`). It registers the staged capability root and includes it in `thread/environmentReady`. The desktop passes `CODEX_APP_TOOLS_PIPE_PATH` to its executor process. The bundled stdio MCP helper (`server.mjs`) uses that variable to connect to the desktop's private pipe (`/tmp/codex-app-tools`); it sends 4-byte little-endian length-prefixed JSON-RPC for `tools/list`, `tools/call`, and `tools/cancel`. The pipe catalog admits the `codex_app` and `plugin_management` namespaces, exposing local chat lifecycle tools (`list_projects`, `create_project`, `list_threads`, `list_archived_threads`, `create_thread`, `send_message_to_thread`, `wait_threads`, `read_thread`, `fork_thread`, `handoff_thread`, `delete_thread`, and thread metadata updates). Its list request carries a catalog selector, not a thread ID. The helper takes call coordinates from MCP metadata (`x-codex-turn-metadata`) and can generate call and turn labels when they are absent. These are protocol fields, not a grant to use a Session.[^desktop-app-tools]

The capability root describes discovery; it does not prove which authenticated execution starts the helper or owns its stdin. YCoding’s authenticated executor accepts optional `threadId` and `toolCallId` in process-start metadata, but no turn ID or separate app-tools launch selector. A caller-supplied thread ID, a shared local user ID, or possession of a socket path cannot assign a tool call to a Session. YCoding's private MCP endpoint uses the authenticated CCA channel instead of the desktop pipe, a substitute pipe, or a task shell.[^cca-carrier]

Like ChatGPT Desktop, YCoding reports the selected capability roots for eligible threads from each page of the durable host's inventory before reading the next page. A later listing failure does not undo a readiness report the host already accepted. An accepted report still does not establish that the Dot loaded the MCP server or called a tool.[^cca][^desktop-app-tools]

Tools invoked by a YCoding assistant retain the real assistant message and call identities. Direct Dot calls use a durable external invocation source. Policy requests, subagent launch, and extension revision 6 preserve that distinction. External records are not synthetic assistant transcript rows, and a cloud turn ID cannot fill an assistant-message field. Stored historical records retain their original source during migration.[^tool-context]

A redacted trace for hosted dispatch would show the selected capability root and server, the authenticated `process/start` for the stdio helper (launcher identity, argument shape, `pipeStdin`, metadata field names and thread binding), and the subsequent `process/write` frames for one MCP initialization, list, call, and cancellation on that same process. Preserve stable placeholders across environment, thread, connection, process, request, turn, and call IDs so their relationships can be checked. Omit tokens, socket paths, real IDs, argument values, and tool outputs. If the hosted consumer uses another route, its equivalent authenticated launch and request sequence is needed instead. Static artifacts establish the desktop’s discovery configuration and pipe contract, not the hosted dispatch sequence.[^desktop-app-tools]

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
[^chatgpt-mcp]: [Add a custom MCP server to ChatGPT](https://developers.openai.com/api/docs/guides/custom-mcp-server)
[^chatgpt-events]: [MCP Events](https://developers.openai.com/plugins/build/mcp-events)
[^cca]: [CCA executor contract](../specs/dots-cca-executor.md), [`wire_env.rs`](../apps/runtime/src/dots/carrier/executor_rpc/wire_env.rs), and [`wire_http.rs`](../apps/runtime/src/dots/carrier/executor_rpc/wire_http.rs)
[^cca-carrier]: [Executor request dispatch](../apps/runtime/src/dots/carrier/executor_rpc/session.rs), [process request types](../apps/runtime/src/dots/carrier/executor_rpc/types.rs), and [Core executor attribution](../apps/core/src/cca/error.rs).
[^tool-context]: [Local direct MCP invocation](../apps/runtime/src/mcp/native.rs), [tool invocation context](../apps/core/src/tools/context/mod.rs), [managed-task launch event](../apps/schema/src/session_orchestration.rs), [task store and indexes](../apps/store/src/session/tables.rs), [extension contracts](../protocol/ycoding/extension/), [permission request](../apps/schema/src/permission.rs), and [Form metadata](../apps/schema/src/form.rs).
[^desktop-app-tools]: ChatGPT Desktop 26.1204.51411, `app.asar` member `.vite/build/early-bootstrap-916-e17b53b8d0d9c1f6.js` (`readCapabilityRoots`, `reportReadyToThreads`, `thread/environmentReady`, and the `exec-server` launch); `plugins/openai-bundled/plugins/codex-app-tools/.mcp.json` and `server.mjs`.
[^bridge]: [`executor.rs`](../apps/client/src/executor.rs)
[^native]: [`executor/native.rs`](../apps/client/src/executor/native.rs)
[^codex]: [Official Codex app-server protocol](https://github.com/openai/codex/tree/d62166e0c83029d2be914c8debbaa9b9a2b37833/codex-rs/app-server-protocol/src/protocol) and [`executor/codex.rs`](../apps/client/src/executor/codex.rs)
