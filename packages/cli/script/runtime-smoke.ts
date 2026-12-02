#!/usr/bin/env bun

import { mkdtemp, mkdir, rm, writeFile } from "node:fs/promises"
import os from "node:os"
import path from "node:path"
import { V5ClientError, YCoding } from "@ycoding-ai/client/v5"
import { smokeArtifact, verifyNativeArtifact } from "./smoke-artifact"

const KEY = "runtime-smoke-openrouter-key"
const PASSWORD = "runtime-smoke-password"
const MODEL_ID = "smoke-model"
const PROVIDER_ID = "openrouter"
const OPENAI_MODEL_ID = "gpt-5.6"
const OPENAI_PROVIDER_ID = "openai"
const OPENAI_AGENT = "openai-smoke"
const OPENAI_SYSTEM = "Runtime smoke synthetic Responses system prompt."
const MCP_SERVER = "runtime-catalog"
const GOAL_SYNTHESIS_TEXT = "Ship the safest database default decision"
const GOAL_STEER_START = "User-proxy steer: begin with the safest database default"
const GOAL_STEER_CONTINUED = "User-proxy steer: finish the task on the user's behalf"

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms))

export function assertUnsentSubagentDescription(error: unknown) {
  if (
    !(error instanceof V5ClientError) ||
    error.status !== "unsent" ||
    error.operation !== "session.subagent.launch" ||
    error.reason !== "Input cannot be represented by v5"
  )
    throw new Error("Oversized subagent description was not rejected by the v5 client before transmission")
}

function failureDetail(error: unknown) {
  if (error instanceof Error) return error.message
  if (typeof error !== "object" || error === null) return String(error)
  return JSON.stringify(
    Object.fromEntries(
      Object.entries(error).filter(([key]) => ["_tag", "message", "reason", "code", "operation"].includes(key)),
    ),
  )
}

function assertClose(actual: number | undefined, expected: number, label: string) {
  if (actual === undefined || Math.abs(actual - expected) > 1e-12)
    throw new Error(`${label}: expected ${expected}, got ${actual ?? "unavailable"}`)
}

async function eventually<T>(fn: () => Promise<T | undefined>, timeout = 15_000): Promise<T> {
  const deadline = Date.now() + timeout
  let lastError: unknown
  while (Date.now() < deadline) {
    try {
      const value = await fn()
      if (value !== undefined) return value
    } catch (error) {
      lastError = error
    }
    await sleep(100)
  }
  throw new Error("Timed out waiting for runtime smoke condition", { cause: lastError })
}

type ProviderBody = Record<string, unknown> & {
  readonly model?: unknown
  readonly max_tokens?: unknown
  readonly messages?: unknown
  readonly input?: unknown
  readonly store?: unknown
  readonly previous_response_id?: unknown
  readonly tools?: unknown
}

function eventStream(...events: ReadonlyArray<Record<string, unknown>>) {
  return events.map((event) => `data: ${JSON.stringify(event)}\n\n`).join("")
}

export function streamResponse(input: {
  index: number
  content: string
  cached?: number
  cacheWrite?: number
  prompt?: number
}) {
  const cached = input.cached ?? (input.index === 1 ? 0 : 900)
  const cacheWrite = input.cacheWrite ?? (input.index === 1 ? 100 : 0)
  const prompt = input.prompt ?? (input.index === 1 ? 1000 : 1200)
  const id = `runtime-smoke-${input.index}`
  return eventStream(
    { type: "response.output_text.delta", item_id: `${id}-message`, delta: input.content },
    {
      type: "response.completed",
      response: {
        id,
        usage: {
          input_tokens: prompt,
          output_tokens: 10,
          total_tokens: prompt + 10,
          input_tokens_details: { cached_tokens: cached, cache_write_tokens: cacheWrite },
          output_tokens_details: { reasoning_tokens: 5 },
        },
      },
    },
  )
}

export function toolCallResponse(input: {
  index: number
  callID: string
  name: string
  arguments: Record<string, unknown>
  prompt: number
  cached: number
  cacheWrite: number
}) {
  const id = `runtime-smoke-${input.index}`
  const item = {
    type: "function_call",
    id: `${id}-function`,
    call_id: input.callID,
    name: input.name,
    arguments: JSON.stringify(input.arguments),
  }
  return eventStream(
    { type: "response.output_item.added", item: { ...item, arguments: "" } },
    { type: "response.function_call_arguments.delta", item_id: item.id, delta: item.arguments },
    { type: "response.output_item.done", item },
    {
      type: "response.completed",
      response: {
        id,
        usage: {
          input_tokens: input.prompt,
          output_tokens: 10,
          total_tokens: input.prompt + 10,
          input_tokens_details: { cached_tokens: input.cached, cache_write_tokens: input.cacheWrite },
          output_tokens_details: { reasoning_tokens: 5 },
        },
      },
    },
  )
}

function responsesToolCall(responseID: string) {
  const item = {
    type: "function_call",
    id: "fc_runtime_smoke",
    call_id: "call_runtime_smoke_openai",
    name: "read",
    arguments: JSON.stringify({ path: "tool-one.txt" }),
  }
  return eventStream(
    { type: "response.output_item.added", item: { ...item, arguments: "" } },
    { type: "response.function_call_arguments.delta", item_id: item.id, delta: item.arguments },
    { type: "response.output_item.done", item },
    {
      type: "response.completed",
      response: {
        id: responseID,
        usage: {
          input_tokens: 1_000,
          input_tokens_details: { cached_tokens: 0, cache_write_tokens: 100 },
          output_tokens: 10,
          output_tokens_details: { reasoning_tokens: 5 },
          total_tokens: 1_010,
        },
      },
    },
  )
}

function responsesText(responseID: string, content: string) {
  return eventStream(
    { type: "response.output_text.delta", item_id: "msg_runtime_smoke", delta: content },
    {
      type: "response.completed",
      response: {
        id: responseID,
        usage: {
          input_tokens: 1_200,
          input_tokens_details: { cached_tokens: 900, cache_write_tokens: 0 },
          output_tokens: 10,
          output_tokens_details: { reasoning_tokens: 5 },
          total_tokens: 1_210,
        },
      },
    },
  )
}

async function main() {
  const artifact = smokeArtifact(process.argv.slice(2), path.resolve(import.meta.dirname, ".."))
  if (artifact.kind === "native") await verifyNativeArtifact(artifact)
  if (!(await Bun.file(artifact.runtime).exists()) || !(await Bun.file(artifact.frontend).exists())) throw new Error("Smoke artifact pair is missing")
  const root = await mkdtemp(path.join(os.tmpdir(), "ycoding-runtime-smoke-"))
  const home = path.join(root, "home")
  const config = path.join(root, "config")
  const data = path.join(root, "data")
  const cache = path.join(root, "cache")
  const state = path.join(root, "state")
  const project = path.join(root, "project")
  await Promise.all([home, config, data, cache, state, project].map((dir) => mkdir(dir, { recursive: true })))

  const mcpCatalog = path.join(project, "mcp-catalog.json")
  const mcpScript = path.join(project, "mcp-server.mjs")
  await Promise.all([
    writeFile(path.join(project, "tool-one.txt"), "runtime smoke tool one\n"),
    writeFile(path.join(project, "tool-two.txt"), "runtime smoke tool two\n"),
    writeFile(
      mcpCatalog,
      JSON.stringify({
        tools: [
          {
            name: "catalog_alpha",
            description: "Runtime smoke catalog alpha",
            inputSchema: { type: "object", properties: {}, additionalProperties: false },
          },
        ],
      }),
    ),
    writeFile(
      mcpScript,
      `import { readFile } from "node:fs/promises"
import { createInterface } from "node:readline"
const catalogFile = process.env.CATALOG_FILE
const send = (message) => process.stdout.write(JSON.stringify(message) + "\\n")
createInterface({ input: process.stdin }).on("line", async (line) => {
  let message
  try { message = JSON.parse(line) } catch { return }
  if (message.method === "notifications/initialized") return
  if (message.id === undefined) return
  if (message.method === "initialize") {
    send({ jsonrpc: "2.0", id: message.id, result: {
      protocolVersion: message.params?.protocolVersion ?? "2025-03-26",
      capabilities: { tools: {} },
      serverInfo: { name: "runtime-smoke", version: "1.0.0" },
    } })
    return
  }
  if (message.method === "tools/list") {
    const catalog = JSON.parse(await readFile(catalogFile, "utf8"))
    send({ jsonrpc: "2.0", id: message.id, result: { tools: catalog.tools } })
    return
  }
  if (message.method === "tools/call") {
    send({ jsonrpc: "2.0", id: message.id, result: { content: [{ type: "text", text: "runtime smoke" }] } })
    return
  }
  if (message.method === "ping") {
    send({ jsonrpc: "2.0", id: message.id, result: {} })
    return
  }
  send({ jsonrpc: "2.0", id: message.id, error: { code: -32601, message: "Method not found" } })
})
`,
    ),
  ])

  const requests: Array<{
    authorization: string | null
    pathname: string
    body: ProviderBody
    model?: unknown
    text: string
    maxTokens?: number
  }> = []
  let rejectedOpenAIContinuation = false
  const provider = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    async fetch(request) {
      const url = new URL(request.url)
      const body = ((await request.json().catch(() => undefined)) ?? {}) as ProviderBody
      const text = JSON.stringify(body)
      const maxTokens = typeof body.max_tokens === "number" ? body.max_tokens : undefined
      requests.push({
        authorization: request.headers.get("authorization"),
        pathname: url.pathname,
        body,
        model: body.model,
        text,
        maxTokens,
      })
      const index = requests.length

      if (url.pathname === "/openai/v1/responses") {
        const input = Array.isArray(body.input) ? body.input : []
        const serializedInput = JSON.stringify(input)
        const previousResponseID =
          typeof body.previous_response_id === "string" ? body.previous_response_id : undefined
        const hasToolOutput = serializedInput.includes('"function_call_output"')
        const hasPrompt = serializedInput.includes("runtime-smoke-openai-continuation")
        if (previousResponseID !== undefined) {
          rejectedOpenAIContinuation = true
          return Response.json(
            {
              error: {
                message: "Previous response state expired",
                type: "invalid_request_error",
                param: "previous_response_id",
                code: "previous_response_not_found",
              },
            },
            { status: 400 },
          )
        }
        if (hasPrompt && !hasToolOutput)
          return new Response(responsesToolCall("resp_runtime_smoke_1"), {
            headers: { "content-type": "text/event-stream" },
          })
        return new Response(responsesText("resp_runtime_smoke_2", "OpenAI fallback complete"), {
          headers: { "content-type": "text/event-stream" },
        })
      }

      if (url.pathname !== "/api/v1/responses") return new Response("Unexpected provider route", { status: 404 })
      const messages = Array.isArray(body.input) ? body.input : []
      const toolResults = messages.filter(
        (message) =>
          typeof message === "object" && message !== null && "type" in message && message.type === "function_call_output",
      ).length
      if (text.includes("runtime-smoke-tool-chain")) {
        if (toolResults === 0)
          return new Response(
            toolCallResponse({
              index,
              callID: "call_runtime_smoke_read_1",
              name: "read",
              arguments: { path: "tool-one.txt" },
              prompt: 1_000,
              cached: 0,
              cacheWrite: 100,
            }),
            { headers: { "content-type": "text/event-stream" } },
          )
        if (toolResults === 1)
          return new Response(
            toolCallResponse({
              index,
              callID: "call_runtime_smoke_read_2",
              name: "read",
              arguments: { path: "tool-two.txt" },
              prompt: 1_200,
              cached: 900,
              cacheWrite: 0,
            }),
            { headers: { "content-type": "text/event-stream" } },
          )
        return new Response(
          streamResponse({ index, content: "Tool chain complete", prompt: 1_300, cached: 1_000, cacheWrite: 0 }),
          { headers: { "content-type": "text/event-stream" } },
        )
      }

      if (text.includes("Goal synthesis request:"))
        return new Response(streamResponse({ index, content: GOAL_SYNTHESIS_TEXT }), {
          headers: { "content-type": "text/event-stream" },
        })
      if (text.includes(artifact.kind === "native" ? "Goal steer request:" : "User-proxy steer request:")) {
        const activeGoal = text.match(/Active goal: ([^\\"]+)/)?.[1]
        const steer = text.includes("Phase: continue") ? GOAL_STEER_CONTINUED : GOAL_STEER_START
        return new Response(streamResponse({ index, content: `${steer}. Goal: ${activeGoal ?? ""}` }), {
          headers: { "content-type": "text/event-stream" },
        })
      }
      if (text.includes(GOAL_STEER_CONTINUED) && !text.includes("Goal completed:"))
        return new Response(
          toolCallResponse({
            index,
            callID: "call_runtime_smoke_goal_complete",
            name: "goal",
            arguments: { action: "complete" },
            prompt: 200,
            cached: 0,
            cacheWrite: 0,
          }),
          { headers: { "content-type": "text/event-stream" } },
        )
      if (text.includes("runtime-smoke-subagent-block")) await sleep(5_000)
      return new Response(
        streamResponse({ index, content: index === 1 ? "First" : "Second" }),
        { headers: { "content-type": "text/event-stream" } },
      )
    },
  })

  const providerUrl = `http://127.0.0.1:${provider.port}/api/v1`
  const openAIProviderUrl = `http://127.0.0.1:${provider.port}/openai/v1`
  await writeFile(
    path.join(project, "ycoding.json"),
    JSON.stringify({
      efficiency: {
        title: "local",
        goal_synthesis: "local",
        openai_responses_continuation: "auto",
      },
      mcp: {
        servers: {
          [MCP_SERVER]: {
            type: "local",
            command: [process.execPath, mcpScript],
            cwd: project,
            environment: { CATALOG_FILE: mcpCatalog },
            codemode: true,
          },
        },
      },
      agents: {
        [OPENAI_AGENT]: {
          description: "Runtime smoke Responses fixture",
          mode: "primary",
          system: OPENAI_SYSTEM,
        },
        reviewer: {
          description: "Runtime smoke managed subagent",
          mode: "subagent",
          model: `${PROVIDER_ID}/${MODEL_ID}`,
          system: "Complete the delegated task and report the final result.",
        },
      },
      providers: {
        openrouter: {
          name: "OpenRouter",
          package: "@ycoding-ai/ai/providers/openrouter",
          settings: { baseURL: providerUrl },
          models: {
            [MODEL_ID]: {
              name: "Runtime Smoke",
              capabilities: { tools: true, input: ["text"], output: ["text"] },
              limit: { context: 100_000, output: 4096 },
              cost: { input: 1, output: 2, cache: { read: 0.1, write: 1.25 } },
            },
          },
        },
        openai: {
          name: "OpenAI",
          package: "@ycoding-ai/ai/providers/openai",
          settings: {
            baseURL: openAIProviderUrl,
            providerOptions: { openai: { store: true } },
          },
          models: {
            [OPENAI_MODEL_ID]: {
              name: "Runtime Smoke OpenAI",
              capabilities: { tools: true, input: ["text"], output: ["text"] },
              limit: { context: 100_000, output: 4096 },
              cost: { input: 1, output: 2, cache: { read: 0.1, write: 1.25 } },
            },
          },
        },
      },
    }),
  )

  const binary = artifact.runtime

  const env = {
    ...process.env,
    HOME: home,
    XDG_CONFIG_HOME: config,
    XDG_DATA_HOME: data,
    XDG_CACHE_HOME: cache,
    XDG_STATE_HOME: state,
    YCODING_PASSWORD: PASSWORD,
    YCODING_VERSION: undefined,
    YCODING_DB: undefined,
    YCODING_CONFIG_DIR: path.join(config, "ycoding"),
    YCODING_CONFIG: undefined,
    YCODING_CONFIG_CONTENT: undefined,
    YCODING_DISABLE_CHANNEL_DB: "1",
    YCODING_CONFIG_PROJECT_DISABLE: "0",
  }
  const server = Bun.spawn([binary, "serve", "--stdio", "--port", "0", ...(artifact.kind === "native" ? ["--frontend-executable", artifact.frontend] : [])], {
    stdin: "pipe",
    stdout: "pipe",
    stderr: "inherit",
    env,
    cwd: project,
  })
  const reader = server.stdout.getReader()
  let readiness = ""
  while (!readiness.includes("\n")) {
    const next = await reader.read()
    if (next.done) break
    readiness += new TextDecoder().decode(next.value)
  }
  reader.releaseLock()
  const line = readiness.split("\n").map((value) => value.trim()).find(Boolean)
  if (!line) throw new Error("Runtime smoke server produced no readiness line")
  const ready = JSON.parse(line) as { url?: unknown }
  if (typeof ready.url !== "string") throw new Error(`Invalid readiness payload: ${line}`)

  const client = YCoding.make({
    endpoint: { url: ready.url, auth: { type: "basic", username: "ycoding", password: PASSWORD } },
    location: { directory: project },
  })

  let phase = "integration readiness"
  let lastDiagnostics: unknown
  let evidenceSessionID: string | undefined
  let summary: string | undefined
  try {
    await eventually(async () => {
      const result = await client.integration.list({ location: { directory: project } })
      const ids = new Set(result.data.map((integration) => integration.id))
      return ids.has(PROVIDER_ID) && ids.has(OPENAI_PROVIDER_ID) ? true : undefined
    })
    phase = "credential storage"
    await Promise.all([
      client.integration.connect.key({ integrationID: PROVIDER_ID, location: { directory: project }, key: KEY }),
      client.integration.connect.key({
        integrationID: OPENAI_PROVIDER_ID,
        location: { directory: project },
        key: KEY,
      }),
    ])
    phase = "model readiness"
    await eventually(async () => {
      const result = await client.model.list({ location: { directory: project } })
      const refs = new Set(result.data.map((model) => `${model.providerID}/${model.id}`))
      return refs.has(`${PROVIDER_ID}/${MODEL_ID}`) && refs.has(`${OPENAI_PROVIDER_ID}/${OPENAI_MODEL_ID}`)
        ? true
        : undefined
    })
    phase = "MCP catalog readiness"
    await eventually(async () => {
      const result = await client.mcp.list({ location: { directory: project } })
      const server = result.data.find((item) => item.name === MCP_SERVER)
      return server?.status.status === "connected" ? true : undefined
    })

    phase = "session creation"
    const session = await client.session.create({
      model: { providerID: PROVIDER_ID, id: MODEL_ID },
      location: { directory: project },
    })
    phase = "archive round trip"
    await client.session.archive({ sessionID: session.id })
    const archived = await client.session.get({ sessionID: session.id })
    if (archived.time.archived === undefined || archived.time.updated !== session.time.updated)
      throw new Error("Archive did not preserve Session activity or record its archive time")
    await client.session.archive({ sessionID: session.id })
    if ((await client.session.get({ sessionID: session.id })).time.archived !== archived.time.archived)
      throw new Error("Repeated archive changed the archive timestamp")
    await client.session.unarchive({ sessionID: session.id })
    await client.session.unarchive({ sessionID: session.id })
    const unarchived = await client.session.get({ sessionID: session.id })
    if (unarchived.time.archived !== undefined || unarchived.time.updated !== session.time.updated)
      throw new Error("Unarchive did not clear archive state while preserving Session activity")
    phase = "pin round trip"
    await client.session.pin({ sessionID: session.id })
    const pinned = await client.session.get({ sessionID: session.id })
    if (pinned.time.pinned === undefined || pinned.time.updated !== session.time.updated)
      throw new Error("Pin did not preserve Session activity or record its pin time")
    await client.session.pin({ sessionID: session.id })
    if ((await client.session.get({ sessionID: session.id })).time.pinned !== pinned.time.pinned)
      throw new Error("Repeated pin changed the pin timestamp")
    await client.session.unpin({ sessionID: session.id })
    await client.session.unpin({ sessionID: session.id })
    if ((await client.session.get({ sessionID: session.id })).time.pinned !== undefined)
      throw new Error("Unpin did not clear pin state")

    phase = "first prompt"
    await client.session.prompt({ sessionID: session.id, text: "First turn" })
    await eventually(async () => {
      if ((await client.session.diagnostics({ sessionID: session.id }))?.requests?.logical !== 1) return undefined
      const outstanding = await client.session.outstanding({})
      return outstanding.data.includes(session.id) || outstanding.running.includes(session.id) ? undefined : true
    })
    phase = "second prompt"
    evidenceSessionID = session.id
    await client.session.prompt({ sessionID: session.id, text: "Second turn" })
    const diagnostics = await eventually(async () => {
      const value = await client.session.diagnostics({ sessionID: session.id })
      lastDiagnostics = value
      return value?.tokens.cacheRead === 900 ? value : undefined
    })

    if (requests.length < 2) throw new Error(`Expected at least two provider requests, got ${requests.length}`)
    if (diagnostics.tokens.uncachedInput !== 300) throw new Error(`Unexpected uncached input: ${diagnostics.tokens.uncachedInput}`)
    if (diagnostics.tokens.cacheRead !== 900) throw new Error(`Unexpected cache read: ${diagnostics.tokens.cacheRead}`)
    if (diagnostics.cache.eligible !== 1200) throw new Error(`Unexpected cache-eligible tokens: ${diagnostics.cache.eligible}`)
    if (diagnostics.cache.hitRatio !== 0.75) throw new Error(`Unexpected cache hit ratio: ${diagnostics.cache.hitRatio}`)
    const expectedContext =
      diagnostics.tokens.uncachedInput +
      diagnostics.tokens.output +
      diagnostics.tokens.reasoning +
      diagnostics.tokens.cacheRead +
      diagnostics.tokens.cacheWrite
    if (diagnostics.context.total !== expectedContext)
      throw new Error(`Context total does not match normalized tokens: ${diagnostics.context.total} != ${expectedContext}`)
    if (diagnostics.context.remaining !== 100_000 - expectedContext)
      throw new Error(`Unexpected context remaining: ${diagnostics.context.remaining}`)

    phase = "provider efficiency tool benchmark"
    const toolRequestsStart = requests.length
    const toolSession = await client.session.create({
      model: { providerID: PROVIDER_ID, id: MODEL_ID },
      location: { directory: project },
    })
    await client.session.prompt({ sessionID: toolSession.id, text: "runtime-smoke-tool-chain" })
    const toolDiagnostics = await eventually(async () => {
      const value = await client.session.diagnostics({ sessionID: toolSession.id })
      return value?.requests?.logical === 3 ? value : undefined
    })
    const toolSummary = toolDiagnostics.requests
    if (!toolSummary) throw new Error("Tool benchmark omitted request diagnostics")
    if (requests.length - toolRequestsStart !== 3)
      throw new Error(`Expected three tool-chain provider requests, got ${requests.length - toolRequestsStart}`)
    if (toolSummary.physical !== 3) throw new Error(`Unexpected tool transport attempts: ${toolSummary.physical}`)
    if (toolSummary.helpers !== 0) throw new Error(`Unexpected tool helper requests: ${toolSummary.helpers}`)
    if (toolSummary.continued !== 0) throw new Error(`Unexpected tool continuations: ${toolSummary.continued}`)
    if (toolSummary.fallback !== 0) throw new Error(`Unexpected tool fallbacks: ${toolSummary.fallback}`)
    if (toolSummary.tokens.input !== 1_500) throw new Error(`Unexpected tool raw input: ${toolSummary.tokens.input}`)
    if (toolSummary.tokens.cache.read !== 1_900)
      throw new Error(`Unexpected tool raw cache read: ${toolSummary.tokens.cache.read}`)
    if (toolSummary.tokens.cache.write !== 100)
      throw new Error(`Unexpected tool raw cache write: ${toolSummary.tokens.cache.write}`)
    if (toolSummary.tokens.output !== 15) throw new Error(`Unexpected tool raw output: ${toolSummary.tokens.output}`)
    if (toolSummary.tokens.reasoning !== 15)
      throw new Error(`Unexpected tool raw reasoning: ${toolSummary.tokens.reasoning}`)
    assertClose(toolSummary.cost, 0.001875, "Tool benchmark estimated cost")
    if (toolSummary.latestNamespace?.length !== 8)
      throw new Error(`Unexpected tool namespace: ${toolSummary.latestNamespace ?? "missing"}`)
    const stableNamespace = toolSummary.latestNamespace

    phase = "cross-session stable prefix"
    const prefixBefore = await client.session.create({
      model: { providerID: PROVIDER_ID, id: MODEL_ID },
      location: { directory: project },
    })
    await client.session.prompt({ sessionID: prefixBefore.id, text: "runtime-smoke-prefix-before-mcp" })
    const beforeDiagnostics = await eventually(async () => {
      const value = await client.session.diagnostics({ sessionID: prefixBefore.id })
      return value?.requests?.latestNamespace ? value : undefined
    })
    if (beforeDiagnostics.requests?.latestNamespace !== stableNamespace)
      throw new Error("Equivalent Sessions did not share the same prompt-cache namespace")

    phase = "MCP CodeMode catalog reload"
    await writeFile(
      mcpCatalog,
      JSON.stringify({
        tools: [
          {
            name: "catalog_beta",
            description: "Runtime smoke catalog beta changed at runtime",
            inputSchema: {
              type: "object",
              properties: { query: { type: "string" } },
              required: ["query"],
              additionalProperties: false,
            },
          },
        ],
      }),
    )
    await client.mcp.disconnect({ server: MCP_SERVER, location: { directory: project } })
    await client.mcp.connect({ server: MCP_SERVER, location: { directory: project } })
    await eventually(async () => {
      const result = await client.mcp.list({ location: { directory: project } })
      const server = result.data.find((item) => item.name === MCP_SERVER)
      return server?.status.status === "connected" ? true : undefined
    })
    const prefixAfter = await client.session.create({
      model: { providerID: PROVIDER_ID, id: MODEL_ID },
      location: { directory: project },
    })
    await client.session.prompt({ sessionID: prefixAfter.id, text: "runtime-smoke-prefix-after-mcp" })
    const afterDiagnostics = await eventually(async () => {
      const value = await client.session.diagnostics({ sessionID: prefixAfter.id })
      return value?.requests?.latestNamespace ? value : undefined
    })
    if (afterDiagnostics.requests?.latestNamespace !== stableNamespace)
      throw new Error("CodeMode MCP catalog churn changed the provider-visible prompt-cache namespace")

    phase = "OpenAI Responses continuation fallback"
    const openAIRequestsStart = requests.length
    const openAISession = await client.session.create({
      agent: OPENAI_AGENT,
      model: { providerID: OPENAI_PROVIDER_ID, id: OPENAI_MODEL_ID },
      location: { directory: project },
    })
    await client.session.prompt({
      sessionID: openAISession.id,
      text: "runtime-smoke-openai-continuation",
    })
    await client.session.wait({ sessionID: openAISession.id })
    const openAIDiagnostics = await client.session.diagnostics({ sessionID: openAISession.id })
    if (openAIDiagnostics?.requests?.fallback !== 1) {
      for await (const event of client.session.log({ sessionID: openAISession.id, follow: false })) {
        if (event.type === "session.execution.failed")
          throw new Error(`OpenAI execution failed: ${event.data.error.type}: ${event.data.error.message}`)
      }
      const observed = requests.slice(openAIRequestsStart).map((request) => ({
        pathname: request.pathname,
        store: request.body.store,
        previousResponseID: request.body.previous_response_id,
        inputItems: Array.isArray(request.body.input) ? request.body.input.length : undefined,
      }))
      throw new Error(
        `OpenAI continuation fallback was not recorded: diagnostics=${JSON.stringify(openAIDiagnostics?.requests)}, requests=${JSON.stringify(observed)}`,
      )
    }
    const openAISummary = openAIDiagnostics.requests
    if (!openAISummary) throw new Error("OpenAI benchmark omitted request diagnostics")
    const openAIRequests = requests
      .slice(openAIRequestsStart)
      .filter((request) => request.pathname.endsWith("/responses"))
    if (openAIRequests.length !== 3)
      throw new Error(`Expected three OpenAI physical attempts, got ${openAIRequests.length}`)
    if (!rejectedOpenAIContinuation) throw new Error("Fake OpenAI provider did not reject continued state")
    if (openAISummary.logical !== 2) throw new Error(`Unexpected OpenAI logical requests: ${openAISummary.logical}`)
    if (openAISummary.physical !== 3) throw new Error(`Unexpected OpenAI attempts: ${openAISummary.physical}`)
    if (openAISummary.continued !== 0)
      throw new Error(`Failed continuation was recorded as continued: ${openAISummary.continued}`)
    if (openAISummary.fallback !== 1) throw new Error(`Unexpected OpenAI fallbacks: ${openAISummary.fallback}`)
    if (openAISummary.tokens.input !== 1_200)
      throw new Error(`Unexpected OpenAI raw input: ${openAISummary.tokens.input}`)
    if (openAISummary.tokens.cache.read !== 900)
      throw new Error(`Unexpected OpenAI raw cache read: ${openAISummary.tokens.cache.read}`)
    if (openAISummary.tokens.cache.write !== 100)
      throw new Error(`Unexpected OpenAI raw cache write: ${openAISummary.tokens.cache.write}`)
    if (openAISummary.tokens.output !== 10)
      throw new Error(`Unexpected OpenAI raw output: ${openAISummary.tokens.output}`)
    if (openAISummary.tokens.reasoning !== 10)
      throw new Error(`Unexpected OpenAI raw reasoning: ${openAISummary.tokens.reasoning}`)
    assertClose(openAISummary.cost, 0.001455, "OpenAI benchmark estimated cost")
    if (openAIRequests[0]?.body.store !== true)
      throw new Error("OpenAI benchmark did not preserve explicitly configured storage")
    if (openAIRequests[0]?.body.previous_response_id !== undefined)
      throw new Error("First OpenAI request unexpectedly referenced previous response state")
    const systemInputs = (input: unknown) => {
      if (!Array.isArray(input)) throw new Error("OpenAI request omitted its input array")
      return input.filter((item: unknown) =>
        typeof item === "object" && item !== null && "role" in item && item.role === "system",
      )
    }
    const promptCopies = openAIRequests.map((request) => systemInputs(request.body.input).filter((item) =>
      "content" in item && JSON.stringify(item.content).includes(OPENAI_SYSTEM),
    ).length)
    if (promptCopies[0] !== 1)
      throw new Error(`First OpenAI request sent ${promptCopies[0]} copies of the system prompt`)
    if (openAIRequests[1]?.body.previous_response_id !== "resp_runtime_smoke_1")
      throw new Error("Second OpenAI request omitted the previous response ID")
    const continuedInput = JSON.stringify(openAIRequests[1]?.body.input)
    if (!continuedInput.includes('"function_call_output"'))
      throw new Error("Continued OpenAI request omitted the new tool result")
    if (continuedInput.includes("runtime-smoke-openai-continuation"))
      throw new Error("Continued OpenAI request resent represented user history")
    if (systemInputs(openAIRequests[1]?.body.input).length !== 0)
      throw new Error("Continued OpenAI request resent the stored system input")
    if (openAIRequests[2]?.body.previous_response_id !== undefined)
      throw new Error("OpenAI fallback retained previous response state")
    const fallbackInput = JSON.stringify(openAIRequests[2]?.body.input)
    if (!fallbackInput.includes("runtime-smoke-openai-continuation") || !fallbackInput.includes('"function_call_output"'))
      throw new Error("OpenAI fallback did not restore full canonical history")
    if (promptCopies[2] !== 1)
      throw new Error(`OpenAI fallback sent ${promptCopies[2]} copies of the system prompt`)

    phase = "autonomy modes API"
    const modeSession = await client.session.create({
      model: { providerID: PROVIDER_ID, id: MODEL_ID },
      location: { directory: project },
    })
    const yoloSet = await client.session.autonomy.set({ sessionID: modeSession.id, payload: { permissions: "yolo" } })
    if (yoloSet.permissions !== "yolo") throw new Error(`YOLO permissions were not persisted: ${yoloSet.permissions}`)
    if (yoloSet.guardrails !== "manual" || yoloSet.answers !== "manual")
      throw new Error("The permissions mode changed a separate guardrails or answers setting")
    const yoloRead = await client.session.autonomy.get({ sessionID: modeSession.id })
    if (yoloRead.permissions !== "yolo") throw new Error(`YOLO permissions did not round-trip: ${yoloRead.permissions}`)
    const permissionSet = await client.session.autonomy.set({ sessionID: modeSession.id, payload: { permissions: "auto" } })
    if (permissionSet.effective.permissions !== "auto" || permissionSet.effective.guardrails !== "manual")
      throw new Error("Auto permissions changed guardrails authority or were not persisted")
    const normal = await client.session.autonomy.set({ sessionID: modeSession.id, payload: { permissions: "manual" } })
    if (normal.permissions !== "manual") throw new Error(`Manual permissions were not restored: ${normal.permissions}`)
    if (normal.answers !== "manual" || normal.effective.guardrails !== "manual")
      throw new Error("Manual permissions unexpectedly enabled automatic answers or guardrail reviews")

    phase = "Session-local answers mode API"
    const autoAnswer = await client.session.autonomy.set({ sessionID: modeSession.id, payload: { answers: "auto" } })
    if (autoAnswer.answers !== "auto" || autoAnswer.permissions !== "manual" || autoAnswer.effective.guardrails !== "manual")
      throw new Error("The answers mode changed approval authority or was not persisted")
    if ((await client.session.autonomy.get({ sessionID: modeSession.id })).answers !== "auto")
      throw new Error("The answers mode did not round-trip")
    const combined = await client.session.autonomy.set({
      sessionID: modeSession.id,
      payload: { permissions: "yolo", guardrails: "auto", answers: "yolo" },
    })
    if (combined.permissions !== "yolo" || combined.guardrails !== "auto" || combined.answers !== "yolo")
      throw new Error("A combined autonomy write did not persist every category")

    const goalSession = await client.session.create({
      model: { providerID: PROVIDER_ID, id: MODEL_ID },
      location: { directory: project },
    })
    if ((await client.session.autonomy.get({ sessionID: goalSession.id })).answers !== "manual")
      throw new Error("Automatic answers leaked into another Session")
    if ((await client.session.autonomy.set({ sessionID: modeSession.id, payload: { answers: "manual" } })).answers !== "manual")
      throw new Error("The answers mode did not reset to manual")

    evidenceSessionID = goalSession.id
    phase = "goal autonomous continuation"
    const goalText = "Choose the safest database default and finish the task"
    const goalSet = await client.session.autonomy.set({
      sessionID: goalSession.id,
      payload: { goal: goalText, maxNoProgress: 2 },
    })
    if (goalSet.goal?.status !== "active")
      throw new Error("Goal mode was not activated")
    const canonicalGoal = goalSet.goal.text
    const completedGoal = await eventually(async () => {
      const value = await client.session.autonomy.get({ sessionID: goalSession.id })
      return value.goal?.status === "completed" ? value : undefined
    }, 30_000)
    if (completedGoal.mode !== "normal") throw new Error(`Completed Goal did not return to normal mode: ${completedGoal.mode}`)
    if (completedGoal.goal?.iteration !== 1)
      throw new Error(`Expected one Goal continuation, got ${completedGoal.goal?.iteration ?? "missing"}`)
    const steerRequest = requests.find(
      (request) =>
        request.text.includes(artifact.kind === "native" ? "Goal steer request:" : "User-proxy steer request:") &&
        request.text.includes("Phase: continue") &&
        request.text.includes(`Active goal: ${canonicalGoal}`),
    )
    if (!steerRequest)
      throw new Error("Goal mode did not generate a continuation user-proxy steer for the canonical goal")
    const continuation = requests.find(
      (request) =>
        request.text.includes(`${GOAL_STEER_CONTINUED}. Goal: ${canonicalGoal}`) &&
        !request.text.includes(artifact.kind === "native" ? "Goal steer request:" : "User-proxy steer request:"),
    )
    if (!continuation) throw new Error("Goal mode did not issue a user-proxy steer continuation request")

    phase = "durable subagent orchestration"
    const subagentParent = await client.session.create({
      model: { providerID: PROVIDER_ID, id: MODEL_ID },
      location: { directory: project },
    })
    const oversizedSubagent = await client.session.subagent
      .launch({
        parentID: subagentParent.id,
        parentAssistantMessageID: "msg_runtime_smoke_oversized",
        toolCallID: "call_runtime_smoke_oversized",
        agent: "reviewer",
        description: "d".repeat(4 * 1024 + 1),
        prompt: "must be rejected before persistence",
        background: true,
      })
      .then(
        () => undefined,
        (error: unknown) => error,
      )
    assertUnsentSubagentDescription(oversizedSubagent)
    if ((await client.session.subagent.list({ parentID: subagentParent.id })).data.length !== 0)
      throw new Error("Oversized subagent payload persisted a task")

    const launchedSubagent = await client.session.subagent.launch({
      parentID: subagentParent.id,
      parentAssistantMessageID: "msg_runtime_smoke_parent",
      toolCallID: "call_runtime_smoke_child",
      agent: "reviewer",
      description: "d".repeat(4 * 1024),
      prompt: "runtime-smoke-subagent-block",
      background: true,
    })
    if (launchedSubagent.description !== "d".repeat(4 * 1024))
      throw new Error("The boundary-length subagent description was not preserved")
    await eventually(async () => {
      const task = (await client.session.subagent.list({ parentID: subagentParent.id })).data.find(
        (item) => item.sessionID === launchedSubagent.sessionID,
      )
      return task?.state === "running" ? task : undefined
    })
    const cancelledSubagent = await client.session.subagent.cancel({
      parentID: subagentParent.id,
      childID: launchedSubagent.sessionID,
    })
    if (cancelledSubagent.state !== "cancelled")
      throw new Error(`Subagent cancellation did not settle durably: ${cancelledSubagent.state}`)
    const persistedSubagent = await eventually(async () => {
      const task = (await client.session.subagent.list({ parentID: subagentParent.id })).data.find(
        (item) => item.sessionID === launchedSubagent.sessionID,
      )
      return task?.state === "cancelled" ? task : undefined
    })

    for (const request of requests) {
      if (request.authorization !== `Bearer ${KEY}`)
        throw new Error(`Provider request ${request.pathname} did not contain the stored bearer credential`)
    }

    summary = `Runtime smoke passed: auth, archive=round-trip, autonomy=round-trip, goal=${completedGoal.goal?.status}, subagent=${persistedSubagent.state}, cache-hit=${diagnostics.cache.hitRatio}, tool-requests=${toolSummary.logical}/${toolSummary.physical}, namespace=${stableNamespace}, openai-fallback=${openAISummary.fallback}, openai-prior-id=${openAIRequests[1]?.body.previous_response_id}, openai-system-prompt-copies=${promptCopies.join("/")}`
  } catch (error) {
    const probe = async (read: () => Promise<unknown>) =>
      read().then(
        (value) => JSON.stringify(value)?.slice(0, 1500),
        (failure) => `unavailable: ${failure instanceof Error ? failure.message : String(failure)}`.slice(0, 300),
      )
    if (evidenceSessionID !== undefined)
      console.error(
        `Runtime smoke session evidence: pending=${await probe(() => client.session.pending.list({ sessionID: evidenceSessionID! }))} active=${await probe(() => client.session.active())} outstanding=${await probe(() => client.session.outstanding({}))} review=${await probe(() => client.review.list({ sessionID: evidenceSessionID! }))} log=${await probe(async () => {
          const types: string[] = []
          for await (const event of client.session.log({ sessionID: evidenceSessionID!, follow: false })) types.push(event.type)
          return types
        })}`,
      )
    console.error(
      `Runtime smoke failure evidence during ${phase}: diagnostics=${JSON.stringify(lastDiagnostics)?.slice(0, 2000)} requests=${JSON.stringify(
        requests.slice(0, 40).map((request, index) => ({
          index: index + 1,
          path: request.pathname,
          model: request.model,
          maxTokens: request.maxTokens,
          inputItems: Array.isArray(request.body.input) ? request.body.input.length : undefined,
        })),
      )}`,
    )
    throw new Error(`Runtime smoke failed during ${phase}: ${failureDetail(error)}`, { cause: error })
  } finally {
    client.transport.close()
    await cleanupRuntimeSmoke(provider, server, root)
  }
  console.log(summary)
}

export async function cleanupRuntimeSmoke(
  provider: { stop(closeActiveConnections: boolean): void | Promise<void> },
  server: { stdin: { end(): void }; kill(): void; exited: Promise<number> },
  root: string,
) {
  await provider.stop(true)
  server.stdin.end()
  if (!(await Promise.race([server.exited.then(() => true, () => true), Bun.sleep(5_000).then(() => false)]))) {
    server.kill()
  }
  await server.exited.catch(() => undefined)
  await rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 })
}

if (import.meta.main) await main()
