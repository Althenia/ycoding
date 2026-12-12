import { expect, test } from "bun:test"
import { fixtureSnapshot, fixtureSourceEpoch, transportFixture } from "./wire-peer"

test("an event already in flight during unsubscribe preserves the socket and pending command", async () => {
  const sessionID = "ses_a"
  let generation = 0
  const lost: string[] = []
  const f = transportFixture({
    mode: "legacy",
    handlers: { onSubscriptionLost: (_, id) => lost.push(id) },
    handler(request, dispatch, socket) {
      if (request.operation === "event.subscribe") socket.result(dispatch, { subscription_id: "sub-" + ++generation })
      if (request.operation === "session.snapshot") {
        const { data } = fixtureSnapshot(sessionID)
        socket.result(dispatch, { data: { ...data, session: { ...data.session, scope: "bound" } } })
      }
      if (request.operation === "event.unsubscribe" || request.operation === "session.interrupt") socket.result(dispatch, { data: {} })
    },
  })
  const socket = f.sockets[0]!
  const subscribe = async () => {
    expect((await f.transport.request("event.subscribe", { sessionID })).status).toBe("ok")
    expect((await f.transport.request("session.snapshot", { sessionID })).status).toBe("ok")
  }
  const event = (id: string) => {
    socket.events(sessionID, [{ id, created: 1, sourceEpoch: fixtureSourceEpoch, type: "session.status", data: { sessionID, status: { type: "busy" } } }])
    f.advance(100)
  }
  try {
    await subscribe()
    socket.holdMessages = true
    event("before")
    socket.body({ case: "streamEnd", value: { $typeName: "ycoding.v5.StreamEnd", subscriptionId: "sub-1" } })
    const command = f.transport.request("session.interrupt", { sessionID })
    const retiring = f.transport.request("event.unsubscribe", { sessionID, input: { subscription_id: "sub-1" } })
    socket.releaseMessages()
    expect(socket.closes).toEqual([])
    expect((await command).status).toBe("ok")
    expect((await retiring).status).toBe("ok")
    expect(lost).toEqual([])
    await subscribe()
    event("after")
    expect(f.batches.flatMap(batch => batch.events.map(event => (event as { id: string }).id))).toEqual(["before", "after"])
    expect(socket.dispatches.filter(frame => frame.operation.diagnosticName === "session.interrupt")).toHaveLength(1)
  } finally { f.transport.close() }
})

test.each(["abort", "timeout"])("late finite log completion after %s leaves command and live event delivery intact", async (reason) => {
  const f = transportFixture({
    handler(request, dispatch, socket) {
      if (request.operation === "event.unsubscribe") socket.result(dispatch, { data: {} })
    },
  })
  const socket = f.sockets[0]!
  try {
    const sessionID = "ses_a"
    const controller = new AbortController()
    const log = f.transport.request("session.log", {
      sessionID, input: { after: 3, follow: false }, signal: controller.signal, timeoutMs: 10,
    })
    socket.result(socket.dispatches.at(-1)!, { subscription_id: "finite-log" })
    socket.holdMessages = true
    socket.log(sessionID, "finite-log", [], 3)
    if (reason === "abort") controller.abort()
    else f.advance(10)
    expect((await log).status).toBe("unknown")
    socket.releaseMessages()
    expect(socket.closes).toEqual([])
    expect(f.batches).toEqual([])
    expect(socket.dispatches.map(d => d.operation.diagnosticName)).toEqual(["session.log", "event.unsubscribe"])
  } finally { f.transport.close() }
})

test("live loss names only the ended owner while sibling delivery, finite log and command continue", async () => {
  const lost: string[][] = []
  let admitted = 0
  const f = transportFixture({
    mode: "legacy",
    handlers: { onSubscriptionLost: (sessionID, id) => lost.push([sessionID, id]) },
    handler(request, dispatch, socket) {
      if (request.operation === "event.subscribe") socket.result(dispatch, { subscription_id: "live-" + ++admitted })
      if (request.operation === "session.snapshot") socket.result(dispatch, fixtureSnapshot(request.sessionID!))
      if (request.operation === "session.log") socket.result(dispatch, { subscription_id: "finite" })
    },
  })
  const socket = f.sockets[0]!
  try {
    for (const sessionID of ["ses_a", "ses_a", "ses_b"]) {
      expect((await f.transport.request("event.subscribe", { sessionID })).status).toBe("ok")
      expect((await f.transport.request("session.snapshot", { sessionID })).status).toBe("ok")
    }
    const log = f.transport.request("session.log", { sessionID: "ses_a", input: { after: 4, follow: false } })
    const command = f.transport.request("session.interrupt", { sessionID: "ses_b" })
    const interrupted = socket.dispatches.at(-1)!
    socket.body({ case: "streamEnd", value: { $typeName: "ycoding.v5.StreamEnd", subscriptionId: "live-1" } })
    socket.log("ses_a", "finite", [], 4)
    for (const sessionID of ["ses_a", "ses_b"])
      socket.events(sessionID, [{ id: "sibling-" + sessionID, created: 1, sourceEpoch: fixtureSourceEpoch, type: "session.status", data: { sessionID, status: { type: "busy" } } }])
    f.advance(100)
    socket.result(interrupted, { data: {} })
    expect(lost).toEqual([["ses_a", "live-1"]])
    expect(await log).toEqual({ status: "ok", value: { watermark: 4 } })
    expect((await command).status).toBe("ok")
    for (const sessionID of ["ses_a", "ses_b"])
      expect(f.batches.filter(batch => batch.sessionID === sessionID).flatMap(batch => batch.events.map(event => (event as { id: string }).id)))
        .toEqual(["sibling-" + sessionID])
    expect(socket.closes).toEqual([])
  } finally { f.transport.close() }
})

test.each(["before send", "after send"])("a cancelled unsubscribe %s preserves the stream's withdrawal intent", async when => {
  const sessionID = "ses_a"
  const lost: string[] = []
  const f = transportFixture({
    mode: "legacy",
    handlers: { onSubscriptionLost: (_, id) => lost.push(id) },
    handler(request, dispatch, socket) {
      if (request.operation === "event.subscribe") socket.result(dispatch, { subscription_id: "live" })
      if (request.operation === "session.snapshot") socket.result(dispatch, fixtureSnapshot(sessionID))
    },
  })
  const socket = f.sockets[0]!
  try {
    await f.transport.request("event.subscribe", { sessionID })
    await f.transport.request("session.snapshot", { sessionID })
    const controller = new AbortController()
    if (when === "before send") controller.abort()
    const release = f.transport.request("event.unsubscribe", { sessionID, input: { subscription_id: "live" }, signal: controller.signal })
    socket.endEvents(sessionID)
    controller.abort()
    expect((await release).status).toBe(when === "before send" ? "unavailable" : "unknown")
    expect(lost).toEqual(when === "before send" ? ["live"] : [])
    expect(socket.closes).toEqual([])
  } finally { f.transport.close() }
})
