import type { EffortLevel, McpSdkServerConfigWithInstance, SDKUserMessage } from "@anthropic-ai/claude-agent-sdk"
import type { CallToolResult, Tool } from "@modelcontextprotocol/server"
import { isAbsolute } from "node:path"
import { isDeepStrictEqual } from "node:util"

const prefix = "mcp__ycoding__"
const maxFrame = 8 * 1024 * 1024

function record(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value)
}

function required(value: unknown): asserts value {
  if (!value) throw new Error("Invalid bridge input")
}

function effort(value: unknown): value is EffortLevel {
  return value === "low" || value === "medium" || value === "high" || value === "xhigh" || value === "max"
}

async function emit(frame: Record<string, unknown>) {
  const line = JSON.stringify(frame) + "\n"
  required(Buffer.byteLength(line) <= maxFrame)
  await new Promise<void>((resolve, reject) =>
    process.stdout.write(line, (error) => (error ? reject(error) : resolve())),
  )
}

async function* commands() {
  let pending = Buffer.alloc(0)
  for await (const bytes of Bun.stdin.stream()) {
    const chunk = Buffer.from(bytes)
    let start = 0
    for (let end = chunk.indexOf(10, start); end !== -1; end = chunk.indexOf(10, start)) {
      required(pending.length + end - start < maxFrame)
      const line = Buffer.concat([pending, chunk.subarray(start, end)])
      const value: unknown = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(line))
      required(record(value))
      yield value
      pending = Buffer.alloc(0)
      start = end + 1
    }
    required(pending.length + chunk.length - start < maxFrame)
    pending = Buffer.concat([pending, chunk.subarray(start)])
  }
  required(!pending.length)
}

function tools(value: unknown): Tool[] {
  required(Array.isArray(value) && value.length <= 512)
  const names = new Set<string>()
  return (value as unknown[]).map((row) => {
    required(record(row) && typeof row.name === "string" && /^tool_[0-9]+$/.test(row.name) && !names.has(row.name))
    required(typeof row.description === "string" && record(row.inputSchema) && row.inputSchema.type === "object")
    names.add(row.name)
    return {
      name: row.name,
      description: row.description,
      inputSchema: row.inputSchema as Tool["inputSchema"],
      annotations: { readOnlyHint: false },
      _meta: { "anthropic/alwaysLoad": true },
    }
  })
}

async function run() {
  const input = commands()
  const first = await input.next()
  required(!first.done)
  const open = first.value
  required(open.type === "open" && typeof open.executable === "string" && isAbsolute(open.executable))
  required(open.model === undefined || (typeof open.model === "string" && /^claude-[a-z0-9-]+$/.test(open.model)))
  required(open.effort === undefined || (open.model && effort(open.effort)))
  required(open.system === undefined || typeof open.system === "string")
  required(
    open.outputTokens === undefined ||
      (typeof open.outputTokens === "string" && /^[1-9][0-9]{0,8}$/.test(open.outputTokens)),
  )
  required(
    open.resume === undefined || (open.model && typeof open.resume === "string" && /^[0-9a-f-]{36}$/.test(open.resume)),
  )

  const definitions = tools(open.tools)
  required(open.model !== undefined || !definitions.length)
  const names = new Set(definitions.map((tool) => prefix + tool.name))
  const expected = new Map<string, { name: string; args: Record<string, unknown> }>()
  const pending = new Map<string, (result: CallToolResult) => void>()
  const seen = new Set<string>()
  const failed = Promise.withResolvers<never>()
  void failed.promise.catch(() => {})
  const abort = new AbortController()
  const fail = () => {
    abort.abort()
    failed.reject(new Error("Claude Agent SDK bridge failed"))
  }
  const mcpServers: Record<string, McpSdkServerConfigWithInstance> = {}
  if (definitions.length) {
    const { Server } = await import("@modelcontextprotocol/server")
    const server = new Server({ name: "ycoding", version: "1" }, { capabilities: { tools: {} } })
    server.setRequestHandler("tools/list", () => ({ tools: definitions }))
    server.setRequestHandler("tools/call", async (request) => {
      const name = prefix + request.params.name
      const args = request.params.arguments ?? {}
      const candidates = [...expected].filter(([, call]) => call.name === name && isDeepStrictEqual(call.args, args))
      const match = candidates.length === 1 ? candidates[0] : undefined
      if (!match) {
        fail()
        return failed.promise
      }
      const [id] = match
      expected.delete(id)
      const result = Promise.withResolvers<CallToolResult>()
      pending.set(id, result.resolve)
      await emit({ type: "tool", id, name, arguments: args }).catch(fail)
      return Promise.race([result.promise, failed.promise])
    })
    mcpServers.ycoding = {
      type: "sdk",
      name: "ycoding",
      instance: server as unknown as McpSdkServerConfigWithInstance["instance"],
    }
  }

  const prompt = new TransformStream<SDKUserMessage, SDKUserMessage>()
  const writer = prompt.writable.getWriter()
  const sessionId = typeof open.resume === "string" ? open.resume : crypto.randomUUID()
  const { query } = await import("@anthropic-ai/claude-agent-sdk")
  const session = query({
    prompt: prompt.readable,
    options: {
      pathToClaudeCodeExecutable: open.executable,
      cwd: process.cwd(),
      env: {
        ...process.env,
        CLAUDE_CODE_MAX_OUTPUT_TOKENS: typeof open.outputTokens === "string" ? open.outputTokens : undefined,
      },
      abortController: abort,
      ...(typeof open.resume === "string" ? { resume: sessionId } : { sessionId }),
      model: typeof open.model === "string" ? open.model : undefined,
      effort: effort(open.effort) ? open.effort : undefined,
      systemPrompt: typeof open.system === "string" ? open.system : undefined,
      permissionMode: "dontAsk",
      tools: [],
      allowedTools: [...names],
      mcpServers,
      strictMcpConfig: true,
      settingSources: [],
      skills: [],
      agents: {},
      persistSession: open.model !== undefined,
      includePartialMessages: true,
      verbatimPrompts: true,
      hooks: {
        PreToolUse: [
          {
            onFailure: "block",
            hooks: [
              async (event, id) => {
                if (
                  event.hook_event_name !== "PreToolUse" ||
                  !id ||
                  !names.has(event.tool_name) ||
                  !record(event.tool_input) ||
                  seen.has(id) ||
                  seen.size >= 4096 ||
                  expected.size + pending.size >= 32
                ) {
                  fail()
                  return { continue: false }
                }
                seen.add(id)
                expected.set(id, { name: event.tool_name, args: event.tool_input })
                return {}
              },
            ],
          },
        ],
      },
    },
  })
  let active = false
  let closing = false
  const drained = { result: Promise.withResolvers<void>() }
  const pump = (async () => {
    for await (const message of session) {
      if (!active) continue
      required(message.session_id === sessionId)
      if (message.type === "system" && message.subtype === "init" && effort(open.effort)) {
        required(message.effort === open.effort)
      }
      if (
        !closing &&
        (message.type === "system" ||
          message.type === "assistant" ||
          message.type === "stream_event" ||
          message.type === "result")
      ) {
        await emit({ type: "event", message })
      }
      if (message.type === "result") {
        if (!closing) required(!expected.size && !pending.size)
        active = false
        drained.result.resolve()
      }
    }
    required(closing)
  })()
  void pump.catch(fail)

  try {
    const init = await Promise.race([session.initializationResult(), failed.promise])
    const account = init.account
    const model = open.model === undefined ? undefined : (await session.getContextUsage({ detail: "summary" })).model
    required(open.model === undefined || model === open.model)
    await emit({
      type: "ready",
      version: init.claude_code_version,
      sessionId,
      model,
      account: {
        apiProvider: account.apiProvider,
        subscriptionType: account.subscriptionType,
        tokenSource: account.tokenSource,
        apiKeySource: account.apiKeySource,
      },
      models: init.models.map((entry) => ({
        value: entry.value,
        resolvedModel: entry.resolvedModel,
        displayName: entry.displayName,
        supportedEffortLevels: entry.supportedEffortLevels,
      })),
    })
    for (;;) {
      const next = await Promise.race([input.next(), failed.promise])
      if (next.done) break
      const command = next.value
      if (command.type === "close" && typeof command.interrupt === "boolean") {
        closing = true
        if (active) {
          required(command.interrupt)
          await session.interrupt()
          await Promise.race([drained.result.promise, failed.promise])
        }
        await writer.close()
        await pump
        break
      }
      if (
        command.type === "prompt" &&
        open.model &&
        !active &&
        typeof command.text === "string" &&
        command.text.trim()
      ) {
        active = true
        drained.result = Promise.withResolvers<void>()
        await writer.write({
          type: "user",
          message: { role: "user", content: command.text },
          parent_tool_use_id: null,
          session_id: sessionId,
        })
        continue
      }
      if (
        command.type === "tool_result" &&
        active &&
        typeof command.id === "string" &&
        typeof command.text === "string" &&
        typeof command.error === "boolean"
      ) {
        const settle = pending.get(command.id)
        required(settle)
        pending.delete(command.id)
        settle({ isError: command.error, content: [{ type: "text", text: command.text }] })
        continue
      }
      throw new Error("Unexpected bridge input")
    }
  } finally {
    closing = true
    fail()
    session.close()
  }
}

await run().catch(async () => {
  await emit({ type: "error", kind: "protocol" })
  process.exitCode = 1
})
