import { describe, expect, test } from "bun:test"
import { createRemoteHttp } from "../src/remote/http"
import { createRemoteStore } from "../src/remote/store"
import { createRemoteTransport } from "../src/remote/transport"
import { noResend } from "./transport-fence"
import { startRelayDouble, waitFor, type RelayHandlerOutcome, type RelayRequestHandler } from "./relay-double"

async function harness(handler: RelayRequestHandler) {
  const relay = await startRelayDouble({ handler, advertisedSessions: ["ses_a", "ses_b"] })
  let ids = 0
  const store = createRemoteStore({
    http: createRemoteHttp({ baseURL: relay.httpURL }),
    createTransport: (deviceID, handlers) => createRemoteTransport({ ...noResend, url: relay.wsURL(deviceID), handlers, resetDelayMs: 10, maxDelayMs: 20 }),
    createMessageID: () => `msg_stop_${++ids}`,
    batchMs: 0,
  })
  await store.load()
  await waitFor(() => store.state().sessions.length > 0)
  await store.selectSession("ses_a")
  return { store, relay, stop: async () => { store.dispose(); await relay.stop() } }
}

const held = () => Promise.withResolvers<RelayHandlerOutcome>()
const prompts = (context: Awaited<ReturnType<typeof harness>>) => context.relay.requests.filter((request) => request.operation === "session.prompt")
const interrupts = (context: Awaited<ReturnType<typeof harness>>) => context.relay.requests.filter((request) => request.operation === "session.interrupt")
const started = { type: "session.execution.started", durable: { aggregateID: "ses_a", seq: 1, version: 1 }, data: { sessionID: "ses_a" } }

describe("remote Session stop of a prompt just sent", () => {
  test("one stop during admission interrupts that Session once the wake reply arrives", async () => {
    const reply = held()
    const context = await harness((request) => request.operation === "session.prompt" ? reply.promise : "default")
    try {
      context.store.setDraft("ses_a", "next words")
      expect(await context.store.sendPrompt({ text: "Stop me", delivery: "steer" })).toBe(true)
      await waitFor(() => prompts(context).length === 1)
      expect(context.store.stopJustSent()).toBe(true)
      expect(context.store.state().justSent?.ses_a?.stop).toBe(true)
      expect(interrupts(context)).toHaveLength(0)
      reply.resolve("default")
      await waitFor(() => interrupts(context).length === 1)
      expect(interrupts(context)[0]?.sessionID).toBe("ses_a")
      expect(context.store.state().justSent?.ses_a).toBeUndefined()
      expect(context.store.state().drafts?.ses_a).toBe("next words")
      expect(context.store.stopJustSent()).toBe(false)
    } finally { reply.resolve("default"); await context.stop() }
  })

  test("a stop after the wake reply and before the running state interrupts at once", async () => {
    const context = await harness(() => "default")
    try {
      await context.store.sendPrompt({ text: "Stop me", delivery: "steer" })
      await waitFor(() => context.store.state().justSent?.ses_a?.woken === true)
      expect(context.store.stopJustSent()).toBe(true)
      await waitFor(() => interrupts(context).length === 1)
    } finally { await context.stop() }
  })

  test("a held stop is sent when the Session is reported running before the reply", async () => {
    const reply = held()
    const context = await harness((request) => request.operation === "session.prompt" ? reply.promise : "default")
    try {
      await context.store.sendPrompt({ text: "Stop me", delivery: "steer" })
      await waitFor(() => prompts(context).length === 1)
      context.store.stopJustSent()
      context.relay.pushEvent("ses_a", started)
      await waitFor(() => interrupts(context).length === 1)
      reply.resolve("default")
      await waitFor(() => !context.store.state().mutations.some((entry) => entry.kind === "prompt"))
      expect(interrupts(context)).toHaveLength(1)
    } finally { reply.resolve("default"); await context.stop() }
  })

  test("a held stop never reaches the Session selected afterwards", async () => {
    const reply = held()
    const context = await harness((request) => request.operation === "session.prompt" ? reply.promise : "default")
    try {
      await context.store.sendPrompt({ text: "Stop me", delivery: "steer" })
      await waitFor(() => prompts(context).length === 1)
      context.store.stopJustSent()
      await context.store.selectSession("ses_b")
      expect(context.store.stopJustSent()).toBe(false)
      reply.resolve("default")
      await waitFor(() => interrupts(context).length === 1)
      expect(interrupts(context).map((request) => request.sessionID)).toEqual(["ses_a"])
    } finally { reply.resolve("default"); await context.stop() }
  })

  test("with nothing just sent, or once running is reported, there is nothing to hold", async () => {
    const context = await harness(() => "default")
    try {
      expect(context.store.stopJustSent()).toBe(false)
      await context.store.sendPrompt({ text: "Run", delivery: "steer" })
      context.relay.pushEvent("ses_a", started)
      await waitFor(() => context.store.state().view?.status === "running")
      expect(context.store.stopJustSent()).toBe(false)
      expect(interrupts(context)).toHaveLength(0)
    } finally { await context.stop() }
  })

  test("a refused prompt leaves nothing to stop", async () => {
    const context = await harness((request) => request.operation === "session.prompt" ? { ok: false, code: "invalid_message", message: "Refused" } : "default")
    try {
      await context.store.sendPrompt({ text: "Refuse me", delivery: "steer" })
      await waitFor(() => context.store.state().mutations.some((entry) => entry.state === "failed"))
      expect(context.store.stopJustSent()).toBe(false)
    } finally { await context.stop() }
  })
})

const foreground = (executionID: string | undefined, sessionID = "ses_a"): RelayHandlerOutcome => ({
  ok: true, value: { data: [{ sessionID, executing: true, executionID }] },
})

describe("phone foreground Stop", () => {
  test("one Escape waits for the exact admission and stops the verified run once, preserving the next draft", async () => {
    const reply = held()
    const context = await harness(request => request.operation === "session.prompt" ? reply.promise
      : request.operation === "session.family.activity" ? foreground("run-one") : "default")
    try {
      await context.store.sendPrompt({ text: "Stop me", delivery: "steer" })
      await waitFor(() => prompts(context).length === 1)
      context.store.setDraft("ses_a", "newer text")
      expect(context.store.stopJustSent("ses_a")).toBe(true)
      expect(context.store.stopJustSent("ses_a")).toBe(true)
      expect(interrupts(context)).toEqual([])
      reply.resolve("default")
      await waitFor(() => interrupts(context).length === 1)
      await waitFor(() => !context.store.state().justSent?.ses_a)
      await context.store.interruptForeground("ses_a")
      expect(interrupts(context)).toMatchObject([{ sessionID: "ses_a", input: { signalOnly: true, expectedExecutionID: "run-one" } }])
      expect(context.store.state().drafts.ses_a).toBe("newer text")
    } finally { reply.resolve("default"); await context.stop() }
  })

  test("an unrelated running report cannot release a held Stop before this input arrives", async () => {
    const reply = held()
    const context = await harness(request => request.operation === "session.prompt" ? reply.promise
      : request.operation === "session.family.activity" ? foreground("admitted-run") : "default")
    try {
      await context.store.sendPrompt({ text: "Stop after admission", delivery: "steer" })
      await waitFor(() => prompts(context).length === 1)
      expect(context.store.stopJustSent("ses_a")).toBe(true)
      context.relay.pushStatus(["ses_a"], [])
      await waitFor(() => context.store.state().sessionStatus?.running.has("ses_a") === true)
      expect(context.relay.requests.some(request => request.operation === "session.family.activity")).toBe(false)
      expect(interrupts(context)).toEqual([])
      context.relay.pushEvent("ses_a", { type: "session.input.admitted", durable: { aggregateID: "ses_a", seq: 1, version: 1 }, data: {
        inputID: prompts(context)[0]!.input?.id, input: { type: "user", delivery: "steer", data: { text: "Stop after admission" } },
      } })
      await waitFor(() => interrupts(context).length === 1)
      reply.resolve("default")
      await waitFor(() => !context.store.state().justSent?.ses_a)
      expect(interrupts(context)).toMatchObject([{ sessionID: "ses_a", input: { signalOnly: true, expectedExecutionID: "admitted-run" } }])
    } finally { reply.resolve("default"); await context.stop() }
  })

  test("a mismatched admission cannot wake a held Stop", async () => {
    const reply = held()
    const context = await harness(request => request.operation === "session.prompt" ? reply.promise
      : request.operation === "session.family.activity" ? foreground("other-run") : "default")
    try {
      await context.store.sendPrompt({ text: "Pending", delivery: "steer" })
      await waitFor(() => prompts(context).length === 1)
      expect(context.store.stopJustSent("ses_a")).toBe(true)
      reply.resolve({ ok: true, value: { data: { id: "msg_other", sessionID: "ses_a", type: "user", delivery: "steer" } } })
      await waitFor(() => !context.store.state().justSent?.ses_a)
      expect(context.relay.requests.filter(request => request.operation === "session.family.activity")).toEqual([])
      expect(interrupts(context)).toEqual([])
    } finally { reply.resolve("default"); await context.stop() }
  })

  test("switching chats retires the phone Stop before the admission reply", async () => {
    const reply = held()
    const context = await harness(request => request.operation === "session.prompt" ? reply.promise
      : request.operation === "session.family.activity" ? foreground("other-run") : "default")
    try {
      await context.store.sendPrompt({ text: "Pending", delivery: "steer" })
      await waitFor(() => prompts(context).length === 1)
      expect(context.store.stopJustSent("ses_b")).toBe(false)
      expect(context.store.stopJustSent("ses_a")).toBe(true)
      await context.store.selectSession("ses_b")
      expect(context.store.state().justSent?.ses_a).toBeUndefined()
      reply.resolve("default")
      await waitFor(() => !context.store.state().mutations.some(entry => entry.kind === "prompt"))
      await context.store.selectSession("ses_a")
      expect(context.relay.requests.filter(request => request.operation === "session.family.activity")).toEqual([])
      expect(interrupts(context)).toEqual([])
    } finally { reply.resolve("default"); await context.stop() }
  })

  test("a withdrawn prompt cannot transfer its held Stop to the next run", async () => {
    const check = held()
    const context = await harness(request => request.operation === "session.family.activity" ? check.promise : "default")
    try {
      await context.store.sendPrompt({ text: "Withdraw this", delivery: "steer" })
      await waitFor(() => context.store.state().justSent?.ses_a?.woken === true)
      expect(context.store.stopJustSent("ses_a")).toBe(true)
      await waitFor(() => context.relay.requests.some(request => request.operation === "session.family.activity"))
      context.relay.pushEvent("ses_a", { type: "session.input.withdrawn", durable: { aggregateID: "ses_a", seq: 2, version: 1 },
        data: { sessionID: "ses_a", inputID: prompts(context)[0]!.input?.id } })
      await waitFor(() => context.store.state().view?.watermark === 2)
      expect(context.store.state().justSent?.ses_a).toBeUndefined()
      check.resolve(foreground("other-run"))
      await context.store.reloadMessages()
      expect(interrupts(context)).toEqual([])
    } finally { check.resolve("default"); await context.stop() }
  })

  test("a terminal event during verification cannot redirect Escape to a replacement", async () => {
    const reply = held()
    const context = await harness(request => request.operation === "session.family.activity" ? reply.promise : "default")
    try {
      context.relay.pushEvent("ses_a", started)
      await waitFor(() => context.store.state().view?.status === "running")
      const stop = context.store.interruptForeground("ses_a")
      await waitFor(() => context.relay.requests.some(request => request.operation === "session.family.activity"))
      context.relay.pushEvent("ses_a", { type: "session.execution.succeeded", durable: { aggregateID: "ses_a", seq: 2, version: 1 }, data: { sessionID: "ses_a" } })
      context.relay.pushEvent("ses_a", { ...started, durable: { ...started.durable, seq: 3 } })
      await waitFor(() => context.store.state().view?.watermark === 3)
      reply.resolve(foreground("replacement"))
      expect((await stop).status).toBe("failed")
      expect(interrupts(context)).toEqual([])
    } finally { reply.resolve("default"); await context.stop() }
  })

  test("a family status, a different root and an unverifiable run cannot authorize Stop", async () => {
    const results: RelayHandlerOutcome[] = [
      { ok: true, value: { data: [{ sessionID: "ses_a", executing: false }] } },
      foreground("other", "ses_b"), foreground(undefined), foreground(" "),
      { ok: true, value: { data: [{ sessionID: "ses_a", executing: true, executionID: "one" }, { sessionID: "ses_a", executing: true, executionID: "two" }] } },
    ]
    const context = await harness(request => request.operation === "session.family.activity" ? results.shift()! : "default")
    try {
      context.relay.pushStatus(["ses_a"], [])
      await waitFor(() => context.store.state().sessionStatus?.running.has("ses_a") === true)
      for (let index = 0; index < 5; index++) expect((await context.store.interruptForeground("ses_a")).status).toBe("failed")
      expect(results).toHaveLength(0)
      expect(interrupts(context)).toEqual([])
    } finally { await context.stop() }
  })

  test("a replacement needs fresh review; a lost receipt never repeats an interrupt on reconnect", async () => {
    let execution = "first"
    const context = await harness(request => request.operation === "session.family.activity" ? foreground(execution)
      : request.operation === "session.interrupt" ? "close" : "default")
    try {
      const review = await context.store.readForeground("ses_a")
      expect(review.run?.executionID).toBe("first")
      execution = "second"
      expect((await context.store.interruptForeground("ses_a", review.run!.revision)).status).toBe("failed")
      expect(interrupts(context)).toEqual([])
      const next = await context.store.readForeground("ses_a")
      expect(next.run?.executionID).toBe("second")
      const stop = context.store.interruptForeground("ses_a", next.run!.revision)
      expect((await context.store.interruptForeground("ses_a")).status).not.toBe("ok")
      expect((await stop).status).toBe("unknown")
      await waitFor(() => context.relay.connections > 1 && context.store.state().live?.status === "live" &&
        context.store.state().notice === "Reconnected. Session history reloaded read-only.")
      expect((await context.store.readForeground("ses_a")).run?.executionID).toBe("second")
      expect((await context.store.interruptForeground("ses_a")).status).not.toBe("ok")
      expect(interrupts(context)).toMatchObject([{ sessionID: "ses_a", input: { signalOnly: true, expectedExecutionID: "second" } }])
    } finally { await context.stop() }
  })

  test("returning to a Session cannot revive a foreground check from its previous selection", async () => {
    const reply = held()
    const context = await harness(request => request.operation === "session.family.activity" ? reply.promise : "default")
    try {
      const stop = context.store.interruptForeground("ses_a")
      await waitFor(() => context.relay.requests.some(request => request.operation === "session.family.activity"))
      await context.store.selectSession("ses_b")
      await context.store.selectSession("ses_a")
      reply.resolve(foreground("stale"))
      expect((await stop).status).not.toBe("ok")
      expect(interrupts(context)).toEqual([])
    } finally { reply.resolve("default"); await context.stop() }
  })
})
