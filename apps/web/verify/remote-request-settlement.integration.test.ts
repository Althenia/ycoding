import { expect, test } from "bun:test"
import { LedgerClass, MOQ_SUBPROTOCOL, MoqCarrier, WireLimit } from "@ycoding-ai/remote"
import { harness } from "../../../infra/cloudflare/test/support/relay"
import { createRemoteTransport } from "../src/remote/transport"
import { noResend } from "../test/transport-fence"

test("timed-out browser requests release the binary relay pending budget and never replay a mutation", async () => {
  const deliveries: Promise<void>[] = []
  const tasks: { at: number; callback: () => void; cancelled: boolean }[] = []
  const dispatches: string[] = []
  let browser: BrowserSocket
  const h = await harness({ send: (id, frame) => {
    if (id === "browser") browser.receive(browser.carrier.send(frame))
  } })
  class BrowserSocket extends EventTarget {
    readyState = 0
    readonly protocol = MOQ_SUBPROTOCOL
    readonly carrier = MoqCarrier.create({ side: "responder", maxIncomingFrameBytes: WireLimit.CLIENT_FRAME_BYTES })
    open() {
      this.readyState = 1
      const opening = this.carrier.start()
      this.dispatchEvent(new Event("open"))
      this.receive(opening)
    }
    send(raw: Uint8Array) {
      const received = this.carrier.receive(raw)
      this.receive(received.send)
      for (const frame of received.frames) deliveries.push(h.relay.handleClientMessage("browser", frame.slice().buffer))
    }
    receive(messages: readonly Uint8Array[]) {
      for (const message of messages) this.dispatchEvent(new MessageEvent("message", { data: message.slice().buffer }))
    }
    close() { this.readyState = 3 }
  }
  browser = new BrowserSocket()
  const agent = await h.attach("agent", "agent")
  await h.attach("browser", "client", {}, undefined, false)
  const transport = createRemoteTransport({
    ...noResend,
    url: "ws://127.0.0.1/moq/v5/client",
    createSocket: () => browser as unknown as WebSocket,
    now: h.now,
    pingIntervalMs: 600_000,
    schedule: (callback, ms) => {
      const task = { at: h.now() + ms, callback, cancelled: false }
      tasks.push(task)
      return () => { task.cancelled = true }
    },
  })
  const flush = async () => { while (deliveries.length) await Promise.all(deliveries.splice(0)) }
  const advance = (ms: number) => {
    h.at(h.now() + ms)
    for (const task of tasks.filter((value) => !value.cancelled && value.at <= h.now())) {
      task.cancelled = true
      task.callback()
    }
  }
  const receiveAgent = async () => {
    const frames = h.receive("agent")
    for (const { frame } of frames) {
      if (frame?.body.case === "request") agent.consume(LedgerClass.NORMAL, frame.deliveryOrdinal, h.now())
    }
    await h.send("agent")
    return frames.flatMap((entry) => entry.decisions)
  }
  transport.connect()
  browser.open()
  await flush()
  try {
    for (let index = 0; index <= WireLimit.PENDING_REQUESTS; index++) {
      const operation = index === 0 ? "session.interrupt" : "session.todo.list"
      const outcome = transport.request(operation, { sessionID: "ses_1", timeoutMs: 25 })
      await flush()
      const dispatched = (await receiveAgent()).find((decision) => decision.type === "dispatch")
      expect(dispatched?.operation.diagnosticName).toBe(operation)
      dispatches.push(dispatched!.operation.diagnosticName)
      advance(25)
      expect(await outcome).toMatchObject(
        index === 0
          ? { status: "unknown", error: { code: "outcome_unknown" } }
          : { status: "failed", error: { code: "timeout" } },
      )
      await flush()
      expect(await receiveAgent()).toContainEqual(expect.objectContaining({ type: "cancelled", requestID: dispatched!.requestID }))
      advance(100)
    }
    expect(h.close).toEqual([])
    browser.close()
    browser.dispatchEvent(new Event("close"))
    h.relay.detach("browser")
    browser = new BrowserSocket()
    await h.attach("browser", "client", {}, undefined, false)
    transport.connect()
    browser.open()
    await flush()
    expect((await receiveAgent()).filter((decision) => decision.type === "dispatch")).toEqual([])

    const fresh = transport.request("session.todo.list", { sessionID: "ses_1" })
    await flush()
    const dispatched = (await receiveAgent()).find((decision) => decision.type === "dispatch")
    expect(dispatched).toBeDefined()
    agent.enqueue(h.result(dispatched!), 512, h.now())
    await h.send("agent")
    expect(await fresh).toEqual({ status: "ok", value: { data: [] } })
    expect(dispatches.filter((name) => name === "session.interrupt")).toHaveLength(1)
    expect(h.close.map(({ id }) => id)).toEqual(["browser"])
  } finally {
    transport.close()
    h.relay.detach("browser")
    h.relay.detach("agent")
  }
})
