import { createRemoteTransport, type RemoteTransportOptions } from "../src/remote/transport"

const sessionID = "ses_recovery"
const at = () => performance.timeOrigin + performance.now()
const field = (value: unknown, key: string): unknown =>
  value && typeof value === "object" ? Reflect.get(value, key) : undefined

export async function runRecovery(url: URL, createSocket?: RemoteTransportOptions["createSocket"], signal?: AbortSignal) {
  const cycles = Number(url.searchParams.get("cycles"))
  const post = async (path: string, body: object) => {
    const headers = createSocket ? { origin: url.origin } : undefined
    const response = await fetch(new URL(path, url), { method: "POST", headers, body: JSON.stringify(body), signal })
    if (!response.ok) throw new Error("Recovery controller refused the sample")
  }
  const fail = (reason: string) => { void post("/failed", { reason }).catch(() => transport.close()) }
  let connected = Promise.withResolvers<void>()
  let received = Promise.withResolvers<void>()
  let epoch: string | undefined
  let detected = 0
  let dial = 0
  let ready = 0
  let rtt: number | undefined
  let cursor = 0
  let live = 0
  let delivered = 0
  let retries = 0
  const transport = createRemoteTransport({
    createSocket,
    url: `ws://${url.host}/moq/v5/client?device=dev_recovery`,
    revision: () => sessionID,
    admit: () => false,
    handlers: {
      onConnection(event) {
        if (event.phase === "closed" && event.established) detected = at()
        if (event.phase === "reconnecting") {
          if (event.delayMs > 2_000) fail("ordinary backoff")
          retries++
        }
        if (event.phase === "connecting") dial = at()
        if (event.phase !== "established") return
        if (event.connection === epoch || event.mapping !== "tracks") fail("connection identity")
        epoch = event.connection
        ready = at()
        rtt = undefined
        connected.resolve()
      },
      onStatus(status) {
        if (status.kind === "open" && status.rttMs !== undefined) rtt = status.rttMs
        if (status.kind === "closed" && !status.retryable && delivered !== (cycles + 1) * 2) fail("terminal close")
      },
      onEvents(id, events) {
        for (const event of events) {
          const seq = cursor + 1
          if (id !== sessionID || field(event, "type") !== "session.renamed" || field(event, "id") !== `evt_${seq}` ||
            field(field(event, "durable"), "seq") !== seq || field(field(event, "data"), "title") !== `revision-${seq}`)
            return fail("stale or unordered delivery")
          cursor = seq
          delivered++
          if (delivered % 2 === 1) live = at()
          if (delivered % 2 === 0) received.resolve()
        }
      },
    },
  })
  const close = () => transport.close()
  signal?.addEventListener("abort", close, { once: true })
  try {
    transport.connect()
    for (let cycle = 0; cycle <= cycles; cycle++) {
      await connected.promise
      const expected = cycle * 3
      const result = await transport.request("session.get", { sessionID })
      const data = result.status === "ok" && field(result.value, "data")
      if (field(data, "id") !== sessionID || field(data, "title") !== `revision-${expected}`) return fail("first read")
      const read = at()
      const sub = await transport.request("event.subscribe", { sessionID })
      if (sub.status !== "ok") return fail("subscription")
      cursor = expected
      const head = await transport.request("session.snapshot", { sessionID })
      const snapshot = head.status === "ok" && field(head.value, "data")
      if (field(field(snapshot, "session"), "title") !== `revision-${expected}` ||
        field(field(snapshot, "watermark"), "seq") !== expected) return fail("gap recovery")
      await received.promise
      if (rtt === undefined || cursor !== expected + 2 || delivered !== (cycle + 1) * 2) return fail("delivery count or RTT")
      await post("/sample", { cycle, detected, dial, ready, read, live, rtt, retries, delivered, browser: createSocket ? "Bun" : navigator.userAgent.match(/Chrome\/(\d+)/)?.[1] })
      if (cycle === cycles) break
      connected = Promise.withResolvers<void>()
      received = Promise.withResolvers<void>()
      retries = 0
      const mutation = await transport.request("session.interrupt", { sessionID })
      if (mutation.status !== "unknown") return fail("ambiguous mutation")
    }
    await post("/complete", { delivered })
  } finally {
    signal?.removeEventListener("abort", close)
    close()
  }
}

if (typeof location !== "undefined") void runRecovery(new URL(location.href)).catch(() => fetch("/failed", { method: "POST" }))
