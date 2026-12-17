import { afterEach, expect, test } from "bun:test"
import { startProxy } from "./planner-proxy"

const upstreamCalls: string[] = []
const upstream = Bun.serve({
  hostname: "127.0.0.1",
  port: 0,
  fetch: async (request) => {
    upstreamCalls.push(`${request.method} ${new URL(request.url).pathname} ${await request.text()}`)
    return Response.json({ choices: [{ message: { content: "ok" } }] })
  },
})
const proxies: ReturnType<typeof startProxy>[] = []

afterEach(() => {
  upstreamCalls.length = 0
  proxies.splice(0).forEach((proxy) => proxy.stop())
})

function proxy() {
  const started = startProxy(`http://127.0.0.1:${upstream.port}`)
  proxies.push(started)
  return started
}

test("pass mode forwards the exact request once and counts it completed", async () => {
  const started = proxy()
  const response = await fetch(`http://127.0.0.1:${started.port}/v1/chat/completions`, { method: "POST", body: "{\"a\":1}" })
  expect(await response.json()).toEqual({ choices: [{ message: { content: "ok" } }] })
  expect(upstreamCalls).toEqual(["POST /v1/chat/completions {\"a\":1}"])
  expect(started.stats()).toEqual({ requests: 1, completed: 1, aborted: 0, refused: 0 })
})

test("a cancelled delayed request is counted aborted and never reaches the model", async () => {
  const started = proxy()
  started.mode({ kind: "delay", milliseconds: 5_000 })
  const cancel = new AbortController()
  const pending = fetch(`http://127.0.0.1:${started.port}/v1/chat/completions`, { method: "POST", body: "{}", signal: cancel.signal })
    .catch(() => "cancelled")
  await Bun.sleep(100)
  cancel.abort()
  expect(await pending).toBe("cancelled")
  await Bun.sleep(100)
  expect(upstreamCalls).toEqual([])
  expect(started.stats()).toEqual({ requests: 1, completed: 0, aborted: 1, refused: 0 })
})

test("a model map routes each request by its model field and refuses an unmapped model", async () => {
  const started = startProxy({ "model-a": `http://127.0.0.1:${upstream.port}` })
  proxies.push(started)
  const send = (model: string) => fetch(`http://127.0.0.1:${started.port}/v1/chat/completions`, { method: "POST", body: JSON.stringify({ model }) })
  expect((await send("model-a")).status).toBe(200)
  expect((await send("model-b")).status).toBe(404)
  expect(upstreamCalls).toEqual(["POST /v1/chat/completions {\"model\":\"model-a\"}"])
  expect(started.stats()).toEqual({ requests: 2, completed: 1, aborted: 0, refused: 1 })
})

test("offline mode refuses with 503 without calling the model", async () => {
  const started = proxy()
  started.mode({ kind: "offline" })
  const response = await fetch(`http://127.0.0.1:${started.port}/v1/chat/completions`, { method: "POST", body: "{}" })
  expect(response.status).toBe(503)
  expect(upstreamCalls).toEqual([])
  expect(started.stats()).toEqual({ requests: 1, completed: 0, aborted: 0, refused: 1 })
})

test("reply mode answers streamed and plain chat completions with the canned text without calling the model", async () => {
  const started = proxy()
  started.mode({ kind: "reply", text: "Noted." })
  const send = (stream: boolean) => fetch(`http://127.0.0.1:${started.port}/v1/chat/completions`,
    { method: "POST", body: JSON.stringify({ model: "m", stream, messages: [{ role: "user", content: "hi" }] }) })
  const streamed = await send(true)
  expect(streamed.headers.get("content-type")).toStartWith("text/event-stream")
  const events = (await streamed.text()).split("\n\n").filter((line) => line.startsWith("data: ")).map((line) => line.slice(6))
  expect(events.at(-1)).toBe("[DONE]")
  const chunks = events.slice(0, -1).map((line) => JSON.parse(line))
  expect(chunks.map((chunk) => chunk.choices[0].delta.content ?? "").join("")).toBe("Noted.")
  expect(chunks.at(-1).choices[0].finish_reason).toBe("stop")
  const plain = await (await send(false)).json()
  expect(plain.choices[0].message).toEqual({ role: "assistant", content: "Noted." })
  expect(plain.choices[0].finish_reason).toBe("stop")
  expect(upstreamCalls).toEqual([])
  expect(started.stats()).toEqual({ requests: 2, completed: 2, aborted: 0, refused: 0 })
})

test("the last forwarded request names the tools the model was offered", async () => {
  const started = proxy()
  const body = { model: "m", tools: [{ type: "function", function: { name: "interaction" } }, { type: "function", function: { name: "execute" } }] }
  await fetch(`http://127.0.0.1:${started.port}/v1/chat/completions`, { method: "POST", body: JSON.stringify(body) })
  expect(await (await fetch(`http://127.0.0.1:${started.port}/__proxy/last`)).json()).toEqual({ model: "m", tools: ["interaction", "execute"] })
})

test("a delayed canned reply answers only after the delay and never calls the model", async () => {
  const started = proxy()
  started.mode({ kind: "delay", milliseconds: 300, text: "Later." })
  const sent = performance.now()
  const reply = await (await fetch(`http://127.0.0.1:${started.port}/v1/chat/completions`, { method: "POST", body: JSON.stringify({ model: "m" }) })).json()
  expect(performance.now() - sent).toBeGreaterThanOrEqual(290)
  expect(reply.choices[0].message.content).toBe("Later.")
  expect(upstreamCalls).toEqual([])
  expect(started.stats()).toEqual({ requests: 1, completed: 1, aborted: 0, refused: 0 })
})

test("script mode plans status, observe, setValue with expectation, observe, then reports the read-back value", async () => {
  const started = proxy()
  started.mode({ kind: "script", label: "Parallel jobs", value: "6" })
  const generation = "6f1c2d6e-8a43-4f3a-9a52-0d3c1c1f0b10"
  const observation = (value: string, revision: number) => JSON.stringify({ type: "observation", observation: { revision, elements: [
    { id: "a1b2c3d4-0000-4000-8000-000000000001", role: "AXButton", label: "Apply", editable: false, actions: ["press"] },
    { id: "a1b2c3d4-0000-4000-8000-000000000002", role: "AXSlider", label: "Parallel jobs", editable: true, actions: ["setValue", "drag"], value } ] } })
  const ask = async (messages: object[]) => {
    const reply = await (await fetch(`http://127.0.0.1:${started.port}/v1/chat/completions`,
      { method: "POST", body: JSON.stringify({ model: "m", messages }) })).json()
    const message = reply.choices[0].message
    const call = message.tool_calls?.[0]
    return call ? { name: call.function.name, arguments: JSON.parse(call.function.arguments), id: call.id } : { text: message.content }
  }
  const history: object[] = [{ role: "system", content: "s" }, { role: "user", content: "change the parallel jobs to six" }]
  const step = async (result: string) => {
    const call = await ask(history)
    if ("name" in call) history.push({ role: "assistant", tool_calls: [{ id: call.id, type: "function", function: { name: call.name, arguments: JSON.stringify(call.arguments) } }] },
      { role: "tool", tool_call_id: call.id, content: result })
    return call
  }
  expect(await step(JSON.stringify({ type: "status", status: { state: "active", generation, control: "background" } })))
    .toMatchObject({ name: "interaction", arguments: { operation: "status" } })
  expect(await step(observation("4", 7))).toMatchObject({ arguments: { operation: "observe", generation } })
  expect(await step(JSON.stringify({ type: "result", result: { outcome: "applied" } }))).toMatchObject({ arguments: { operation: "perform", generation, revision: 7,
    action: { platform: "macos", type: "setValue", elementID: "a1b2c3d4-0000-4000-8000-000000000002", text: "6" },
    expect: { label: "Parallel jobs", value: "6" } } })
  expect(await step(observation("6", 8))).toMatchObject({ arguments: { operation: "observe", generation } })
  expect(await ask(history)).toEqual({ text: "Parallel jobs is now 6." })
  expect(upstreamCalls).toEqual([])
})

test("script mode drags a slider that offers no setValue to the configured position and stops on a paused grant", async () => {
  const started = proxy()
  started.mode({ kind: "script", label: "Parallel jobs", value: "6", percent: 33 })
  const generation = "6f1c2d6e-8a43-4f3a-9a52-0d3c1c1f0b10"
  const slider = "a1b2c3d4-0000-4000-8000-000000000002"
  const call = (id: string, input: object) => ({ role: "assistant", tool_calls: [{ id, type: "function", function: { name: "interaction", arguments: JSON.stringify(input) } }] })
  const ask = async (messages: object[]) => (await (await fetch(`http://127.0.0.1:${started.port}/v1/chat/completions`,
    { method: "POST", body: JSON.stringify({ model: "m", messages }) })).json()).choices[0].message
  const base = [{ role: "user", content: "change the parallel jobs to six" }, call("c1", { operation: "status" }),
    { role: "tool", tool_call_id: "c1", content: JSON.stringify({ type: "status", status: { state: "active", generation } }) }, call("c2", { operation: "observe", generation }),
    { role: "tool", tool_call_id: "c2", content: JSON.stringify({ type: "observation", observation: { revision: 1, elements: [
      { id: slider, role: "AXSlider", label: "Parallel jobs", editable: false, actions: ["drag"], value: "4" }] } }) }]
  expect(JSON.parse((await ask(base)).tool_calls[0].function.arguments)).toEqual({ operation: "perform", generation, revision: 1,
    action: { platform: "macos", type: "drag", elementID: slider, positionPercent: 33 }, expect: { label: "Parallel jobs", value: "6" } })
  const paused = [{ role: "user", content: "change the parallel jobs to six" }, call("c1", { operation: "status" }),
    { role: "tool", tool_call_id: "c1", content: JSON.stringify({ type: "status", status: { state: "paused", generation, reason: "foreground_required" } }) }]
  expect((await ask(paused)).content).toBe("Live control is paused: foreground_required.")
})

test("script mode asks for confirmation when a perform is refused for it and performs once confirmed", async () => {
  const started = proxy()
  started.mode({ kind: "script", label: "Parallel jobs", value: "7", percent: 40 })
  const generation = "6f1c2d6e-8a43-4f3a-9a52-0d3c1c1f0b10"
  const slider = "a1b2c3d4-0000-4000-8000-000000000002"
  const perform = { operation: "perform", generation, revision: 1, action: { platform: "macos", type: "drag", elementID: slider, positionPercent: 40 },
    expect: { elementID: slider, value: "7" } }
  const call = (id: string, input: object) => ({ role: "assistant", tool_calls: [{ id, type: "function", function: { name: "interaction", arguments: JSON.stringify(input) } }] })
  const ask = async (messages: object[]) => (await (await fetch(`http://127.0.0.1:${started.port}/v1/chat/completions`,
    { method: "POST", body: JSON.stringify({ model: "m", messages }) })).json()).choices[0].message
  const refused = [{ role: "user", content: "change the parallel jobs to seven" }, call("c1", { operation: "status" }),
    { role: "tool", tool_call_id: "c1", content: JSON.stringify({ type: "status", status: { state: "active", generation } }) }, call("c2", perform),
    { role: "tool", tool_call_id: "c2", content: JSON.stringify({ type: "result", result: { outcome: "refused", reason: "confirmation_required" } }) },
    { role: "user", content: "Live control: drag 40% failed" }]
  expect(JSON.parse((await ask(refused)).tool_calls[0].function.arguments)).toEqual({ ...perform, operation: "confirm" })
  const confirmed = [...refused, call("c3", { ...perform, operation: "confirm" }), { role: "tool", tool_call_id: "c3", content: JSON.stringify({ type: "confirmed" }) }]
  expect(JSON.parse((await ask(confirmed)).tool_calls[0].function.arguments)).toEqual(perform)
  const pending = [...refused, call("c3", { ...perform, operation: "confirm" }), { role: "tool", tool_call_id: "c3", content: JSON.stringify({ type: "confirmation_pending" }) }]
  expect(JSON.parse((await ask(pending)).tool_calls[0].function.arguments)).toEqual({ operation: "status" })
  const waiting = [...pending, call("c4", { operation: "status" }),
    { role: "tool", tool_call_id: "c4", content: JSON.stringify({ type: "status", status: { state: "active", generation, task: { intent: 2, pendingDecisions: 1 } } }) }]
  expect(JSON.parse((await ask(waiting)).tool_calls[0].function.arguments)).toEqual({ operation: "status" })
  const settled = [...waiting, call("c5", { operation: "status" }),
    { role: "tool", tool_call_id: "c5", content: JSON.stringify({ type: "status", status: { state: "active", generation, task: { intent: 2, pendingDecisions: 0 } } }) }]
  expect(JSON.parse((await ask(settled)).tool_calls[0].function.arguments)).toEqual(perform)
})
