# Tools

Status: **Current semantic overview.** The Plugin package owns the public tool type; Core owns registration, settlement, and generic output bounding.

## Tool Declarations

The runtime has one structural declaration for locally executable tools. Typed tools declare schemas, execution, and optional model-facing projection together:

```ts
const read = Tool.make({
  description: "Read a file",
  input: Schema.Struct({ path: Schema.String }),
  output: Schema.Struct({ content: Schema.String }),
  execute: ({ path }, context) => readFile(path, context),
  toModelOutput: ({ output }) => [{ type: "text", text: output.content }],
})
```

`structured` and `toStructuredOutput` may expose a smaller validated result than the complete execution output. Dynamic MCP and manifest tools use the same declaration with runtime JSON Schema.

Built-ins and statically authored plugin tools use this same constructor and execution contract.

`Tool.Definition` is a transparent structural value with exactly one executor. Effect schemas and schemas implementing both Standard Schema V1 and Standard JSON Schema V1 are accepted. The Tool module derives model definitions and interprets invocations for the registry; callers normally rely on `Tool.make` inference rather than naming the declaration type.

Standard input schemas validate model input into the handler value. Standard output schemas validate the handler result into the model-facing value. Effect codecs retain their native decode-input and encode-output directions.

Input and output codecs are self-contained. Schema conversion cannot require services. Tool dependencies are acquired during construction and captured by `execute`.

## Call identity

Core distinguishes a Session assistant from a Dots controller. In the server process, a native Dots `Channel` provides the authority to list and call controller tools. Neither operation accepts a caller-supplied identity. `session_list` and `session_create` require no Session ID. `session_inspect`, `session_prompt`, and `session_interrupt` take the ID of the root to act on. Calls enforce the Channel’s access and ownership rules without creating a local assistant message. These operations are not a public network endpoint.

A Session assistant calls tools with this context:

```ts
interface Tool.Context {
  readonly sessionID: Session.ID
  readonly agent: Agent.ID
  readonly messageID: SessionMessage.ID
  readonly callID: string
  readonly invocationID?: string
  readonly progress: (update: Tool.Progress) => Effect.Effect<void>
}
```

`messageID` is the durable ID of the assistant message containing the call. The Session runner owns this association and supplies the context to the registry; the registry does not infer it.

`callID` identifies the outer provider call and its permission sources. For nested calls, `invocationID` identifies a leaf uniquely across Session, assistant message, outer call and leaf index; Jobs and subagent operations use it for identity and idempotency. Direct operation IDs are unchanged.

Shells created by the built-in shell tool expose that identity as `Shell.Info.toolCallID`. A client holding a tool-call ID resolves the corresponding `Shell.ID` from `GET /api/shell` and pages output through `GET /api/shell/:id/output`; shells created outside a Session tool invocation omit the field.

The shell tool starts commands immediately after permission and family-cap checks. Its optional `background` input returns with a running shell ID and delivers completion automatically. `GET /api/shell` lists running shells; terminal shells remain available through their ID and output endpoints until removed. Removing a running shell resolves its waiters with status `killed` after process cleanup succeeds.

`GET /api/shell/:id/output` returns one page of the captured combined output at an absolute byte cursor. `GET /api/shell/:id` reports a terminal status only after the combined capture finishes flushing. A page ends on a character boundary, reading at most three bytes past the requested `limit` to complete a character that straddles the budget, so paging never splits a character the command wrote. A trailing byte sequence that is an incomplete but valid character prefix is held back while the command runs: the page reports the completed prefix, or nothing at the returned cursor, without advancing. Once the capture settles, those bytes decode as the replacement characters standard UTF-8 decoding produces, so paging from cursor `0` to `cursor == size` reproduces exactly the bytes the command wrote, for valid and malformed captures alike. A zero `limit` reads nothing and leaves the cursor unchanged, and a cursor at or past `size` clamps to `size`.

Decoded tool input is passed separately to `execute`. Raw provider input and domain services do not belong in the invocation context.

Effect interruption is the cancellation mechanism. Tools may translate expected typed failures into `ToolFailure`, but must not translate interruption or defects into model-visible failures.

## Registrations Are Scoped

Tools are named when registered:

```ts
yield *
  tools.register({
    read,
    write,
    grep,
  })
```

The record key is the authored name. Registration normalizes it before deriving the effective model-facing name. A reusable tool value has no intrinsic name.

```ts
interface Tools {
  readonly register: (
    tools: Readonly<Record<string, Tool.AnyTool>>,
  ) => Effect.Effect<void, Tool.RegistrationError, Scope.Scope>
}
```

Registration replaces unsupported name characters with `_` and reserves `execute` for Code Mode.

Code Mode calls each tool at its normalized name, or at `<namespace>.<name>` when the registration options set `namespace`. The `paths` option maps tool names to replacement Code Mode paths; each dot-separated segment must match `^[A-Za-z][A-Za-z0-9_-]{0,63}$`. A path changes neither the registered name nor permission or capability matching. Two visible tools with one Code Mode path fail the request, and Code Mode rejects two definitions for one canonical path.

Every visible canonical tool is available through `execute`. Registration option `codemode` defaults to `true`, advertising the tool through Code Mode only; `false` also advertises its direct provider definition. A wholly denied permission action or excluded capability hides the tool from both surfaces. Disabling `execute` by permission or capability disables Code Mode without removing independently advertised direct tools. The leaf still owns execution permissions and guardrails on either path.

A Location plugin receives only the narrow `Tools` registration capability, not the internal registry. Each activation acquires the Location's services, constructs its tools, and registers them in a fresh plugin-owned Scope.

Within one placement:

- The latest active registration for a name wins.
- Closing a registration removes only that registration.
- Closing the winner reveals the next-latest active registration.
- Mutating the caller's registration record later does not change the captured registration.

## Built-Ins Use The Same Contract

Built-ins use the same tool API while capturing trusted Location services:

```ts
const filesystem = yield * FileSystem.Service
const permission = yield * Permission.Service
const tools = yield * Tools.Service

yield *
  tools.register({
    grep: Tool.make({
      description: "Search file contents",
      input: Input,
      output: Output,
      execute: (input, context) =>
        Effect.gen(function* () {
          const root = yield* filesystem.resolveRoot(input)

          yield* permission.assert({
            sessionID: context.sessionID,
            agent: context.agent,
            source: {
              type: "tool",
              messageID: context.messageID,
              callID: context.callID,
            },
            action: "grep",
            resources: [input.pattern],
            save: ["*"],
            metadata: { root: root.resource },
          })

          return yield* filesystem.grep(input, root)
        }).pipe(/* translate expected typed errors to ToolFailure */),
    }),
  })
```

Trusted tools formulate and sequence permission requests. `Permission` evaluates policy and manages approval. The registry does not inject an `assertPermission` helper.

The built-in `glob` and `grep` tools canonicalize their search roots and reject escapes from the active Location. `grep` also accepts a direct absolute managed tool-output file; a direct file search checks `read` before scanning, while a directory search checks `read` on each matched file before returning results. A denied file fails the whole result. `webfetch` checks the destination URL's permission before following each HTTP redirect, with at most ten redirects.

The built-in `worktree` tool accepts `{ action: "list" }` or `{ action: "create", name }`, with names matching `^[a-z0-9][a-z0-9-]{0,62}$`. Listing returns paths, known branches, and current-Location flags for the current repository's Git worktrees. Creation uses `ProjectCopy.Service` with the internal Git worktree strategy, stores `<data>/worktrees/<repo-key>/<name>`, and creates branch `<name>` without moving the Session. The repository key is `repo_` followed by SHA-256 of the canonical Git common directory. Permission action `worktree` defaults to allow (ask for the read-only BTW advisor); creation additionally reserves the Session `file_mutation` guardrail. There is no remove action. A path under the managed repository key is exempt from `external_directory` only when Git lists its containing directory as a linked worktree of the current repository; file/tool permission rules still apply.

Sharing a tool type does not imply equal authority. Built-ins and trusted Location plugins may capture services that are not available to application tools.

## Requests Capture Tool Values

The Location-scoped registry owns effective lookup and settlement. For each local call it:

1. Resolves one effective named registration.
2. Decodes provider input with the input codec.
3. Invokes the tool with the runner-supplied context.
4. Encodes the returned output with the output codec.
5. Projects encoded output into model-facing content.
6. Bounds the complete model-facing output.
7. Runs `execute.after` hooks with the bounded settlement.
8. Returns the settlement to the runner for durable publication.

Invalid input never invokes the tool. Invalid output never produces a successful settlement.

`toModelOutput` is pure and total. When omitted, the encoded output remains structured output; an encoded string is also projected as text. Projection does not receive invocation identity because presentation depends only on validated input and output.

Each model request captures the effective registered `Tool` value for every advertised name. Settlement executes those captured values; later registration changes affect later requests.

Nested Code Mode calls use the same registry before and after hooks as direct calls. They retain the outer call identity in permission sources and use distinct invocation IDs for Job and subagent operations. Nested programs receive the complete structured result; generic model-output bounding applies to the outer `execute` settlement, not each intermediate result. Producer-owned capture limits still apply.

Host `execute.toolCalls` metadata retains each call's display path, status and input, and optional leaf `id`, registered `name`, and `structured` result. The durable `session.tool.invocation-settled` v1 event records one actual leaf before its await returns, so sequential skill and resource calls can consume their results in one execution. Its payload contains `sessionID`, `assistantMessageID`, outer `callID`, and `invocation`: leaf allocation `index`, `id`, registered `name`, display `tool`, `status` (`completed` or `error`), and optional `input` and `structured`. The projector folds leaf receipts into the existing outer tool part on success or failure; full progress remains ephemeral, and final settlement does not duplicate the leaf facts. Completed mutations and receipts survive a later program failure or restart. Metadata volume grows with nested results; it is not silently truncated or reconstructed. The model receives the program's final return, logs, and collected media, not intermediate structured receipts or additional provider tool parts. A nested completion declaration requires a completed `task_complete` receipt with `structured.recorded: true` in a successful outer `execute` settlement, plus the normal execution, final reply, and unfinished-work gates.

## Producers And The Registry Own Different Limits

Producers may cap capture or spool data before a complete tool result exists. For example, a process tool may retain output it cannot keep in memory. Producer limits must report their own loss accurately; they are separate from registry bounding and cannot claim to reconstruct bytes already discarded.

After projection, the registry bounds the channel sent to the provider. When content exists, only its textual parts are measured; structured metadata is retained unchanged without being double-counted, and native media remains unchanged under producer-owned limits. When content is empty, the structured output is measured. Oversized provider-facing text or structured output is retained in managed storage and replaced with a bounded text preview while structured metadata and media are preserved; if complete retention fails, settlement fails operationally rather than publishing lossy success. Managed paths never appear in `Tool.make`, tool output schemas, or projection callbacks solely for retention bookkeeping.

`execute.after` hooks receive the bounded settlement and its internal managed paths. Hooks may deliberately transform that settlement; the registry does not apply a second bounding pass afterward.

## Failures Preserve Interruptions

Outcomes remain distinct:

- `ToolFailure` is an expected model-visible failure.
- Interruption cancels the invocation and is not a tool result.
- Unexpected typed errors and defects follow the runner's operational failure policy.
- Unknown and invalid calls become explicit model-visible settlement errors without invoking a handler.

Leaf tools translate only errors they deliberately classify as recoverable. Broad cause-catching around an executor is invalid because it consumes interruption and defects.

## Laws

- **Single executor:** `Tool.make(config)` can invoke only `config.execute`.
- **Codec boundary:** execution observes decoded input; projection observes encoded output.
- **Durable identity:** invocation-owned records use the exact Session, agent, assistant message, and call IDs supplied by the runner.
- **Scoped registration:** closing a Scope removes exactly its registration and reveals any prior active overlay.
- **Captured execution:** a call executes the registered `Tool` value advertised in its model request.
- **Storage encapsulation:** domain output does not change according to model-output bounding or retention policy.
