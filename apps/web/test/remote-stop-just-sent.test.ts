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
