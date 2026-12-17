import { plan, type Plan } from "./scripted-planner"

export type Mode = { kind: "pass" } | { kind: "delay", milliseconds: number, text?: string } | { kind: "offline" } | { kind: "reply", text: string } | { kind: "script", label: string, value: string, percent?: number, milliseconds?: number }

function isMode(value: unknown): value is Mode {
  if (typeof value !== "object" || value === null || !("kind" in value)) return false
  if (value.kind === "delay") {
    return "milliseconds" in value && typeof value.milliseconds === "number" && (!("text" in value) || typeof value.text === "string")
  }
  if (value.kind === "reply") return "text" in value && typeof value.text === "string"
  if (value.kind === "script") return "label" in value && typeof value.label === "string" && "value" in value && typeof value.value === "string"
  return value.kind === "pass" || value.kind === "offline"
}

function canned(answer: string | Plan, body: ArrayBuffer) {
  const parsed: unknown = body.byteLength > 0 ? JSON.parse(new TextDecoder().decode(body)) : null
  const planned = typeof answer === "string" ? { text: answer } : answer
  const call = "call" in planned && typeof planned.call === "object" && planned.call !== null && "name" in planned.call && "arguments" in planned.call
    ? { id: `call_${crypto.randomUUID().replaceAll("-", "")}`, type: "function", function: { name: String(planned.call.name), arguments: JSON.stringify(planned.call.arguments) } }
    : null
  const text = "text" in planned ? planned.text : null
  const finish = call ? "tool_calls" : "stop"
  const stream = typeof parsed === "object" && parsed !== null && "stream" in parsed && parsed.stream === true
  const model = typeof parsed === "object" && parsed !== null && "model" in parsed ? String(parsed.model) : "canned"
  const base = { id: `chatcmpl-${crypto.randomUUID()}`, created: Math.floor(Date.now() / 1000), model }
  if (!stream) {
    return Response.json({ ...base, object: "chat.completion", choices: [{ index: 0, message: { role: "assistant", content: text, ...(call ? { tool_calls: [call] } : {}) }, finish_reason: finish }],
      usage: { prompt_tokens: 1, completion_tokens: 1, total_tokens: 2 } })
  }
  const chunk = (delta: object, finish: string | null) =>
    `data: ${JSON.stringify({ ...base, object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason: finish }] })}\n\n`
  const delta = call ? { role: "assistant", tool_calls: [{ index: 0, ...call }] } : { role: "assistant", content: text }
  const events = [chunk(delta, null), chunk({}, finish), "data: [DONE]\n\n"].join("")
  return new Response(events, { headers: { "content-type": "text/event-stream" } })
}

function pause(milliseconds: number, signal: AbortSignal) {
  return new Promise<boolean>((resolve) => {
    const timer = setTimeout(() => resolve(true), milliseconds)
    signal.addEventListener("abort", () => {
      clearTimeout(timer)
      resolve(false)
    }, { once: true })
  })
}

function offered(body: ArrayBuffer) {
  const parsed: unknown = body.byteLength > 0 ? JSON.parse(new TextDecoder().decode(body)) : null
  if (typeof parsed !== "object" || parsed === null) return null
  const tools = "tools" in parsed && Array.isArray(parsed.tools) ? parsed.tools : []
  const names = tools.flatMap((tool: unknown) => typeof tool === "object" && tool !== null && "function" in tool
    && typeof tool.function === "object" && tool.function !== null && "name" in tool.function ? [String(tool.function.name)] : [])
  return { model: "model" in parsed ? String(parsed.model) : "", tools: names }
}

function target(upstream: string | Record<string, string>, body: ArrayBuffer) {
  if (typeof upstream === "string") return upstream
  const parsed: unknown = body.byteLength > 0 ? JSON.parse(new TextDecoder().decode(body)) : null
  const model = typeof parsed === "object" && parsed !== null && "model" in parsed ? String(parsed.model) : ""
  return upstream[model] ?? null
}

export function startProxy(upstream: string | Record<string, string>, port = 0) {
  const counts = { requests: 0, completed: 0, aborted: 0, refused: 0 }
  const state: { mode: Mode, last: ReturnType<typeof offered> } = { mode: { kind: "pass" }, last: null }
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port,
    idleTimeout: 0,
    fetch: async (request) => {
      const path = new URL(request.url).pathname
      if (path === "/__proxy/stats") return Response.json(counts)
      if (path === "/__proxy/last") return Response.json(state.last)
      if (path === "/__proxy/mode") {
        const mode: unknown = await request.json()
        if (!isMode(mode)) return new Response("unknown mode", { status: 400 })
        state.mode = mode
        return Response.json(state.mode)
      }
      counts.requests += 1
      if (state.mode.kind === "offline") {
        counts.refused += 1
        return new Response("planner offline", { status: 503 })
      }
      const body = await request.arrayBuffer()
      state.last = offered(body)
      if (state.mode.kind === "reply") {
        counts.completed += 1
        return canned(state.mode.text, body)
      }
      if (state.mode.kind === "script") {
        const delayed = state.mode.milliseconds ?? 0
        if (delayed > 0 && !(await pause(delayed, request.signal))) {
          counts.aborted += 1
          return new Response(null, { status: 499 })
        }
        if (state.mode.kind !== "script") return new Response("mode changed", { status: 503 })
        counts.completed += 1
        const parsed: unknown = JSON.parse(new TextDecoder().decode(body))
        const messages = typeof parsed === "object" && parsed !== null && "messages" in parsed && Array.isArray(parsed.messages) ? parsed.messages : []
        return canned(plan(messages, state.mode.label, state.mode.value, state.mode.percent), body)
      }
      const mode = state.mode
      const proceed = mode.kind === "delay" ? await pause(mode.milliseconds, request.signal) : !request.signal.aborted
      if (!proceed) {
        counts.aborted += 1
        return new Response(null, { status: 499 })
      }
      if (mode.kind === "delay" && mode.text !== undefined) {
        counts.completed += 1
        return canned(mode.text, body)
      }
      const base = target(upstream, body)
      if (!base) {
        counts.refused += 1
        return new Response("unknown model", { status: 404 })
      }
      const headers = new Headers(request.headers)
      headers.delete("host")
      const response = await fetch(`${base}${path}`, { method: request.method, headers, body, signal: request.signal })
        .catch(() => null)
      if (!response) {
        counts.aborted += 1
        return new Response(null, { status: 499 })
      }
      counts.completed += 1
      return new Response(response.body, { status: response.status, headers: response.headers })
    },
  })
  return {
    port: server.port,
    stats: () => ({ ...counts }),
    mode: (mode: Mode) => { state.mode = mode },
    stop: () => server.stop(true),
  }
}

if (import.meta.main) {
  const [upstream, port] = process.argv.slice(2)
  if (!upstream) throw new Error("Usage: planner-proxy.ts <upstream base URL | JSON model map> [port]")
  const routes: unknown = upstream.startsWith("{") ? JSON.parse(upstream) : upstream
  const started = startProxy(typeof routes === "string" ? routes : Object.fromEntries(Object.entries(routes ?? {}).map(([model, url]) => [model, String(url)])), Number(port ?? 0))
  console.log(JSON.stringify({ port: started.port, upstream }))
}
