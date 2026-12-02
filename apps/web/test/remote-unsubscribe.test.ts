import { expect, test } from "bun:test"
import { fixtureSnapshot, fixtureSourceEpoch, transportFixture } from "./wire-peer"

test("an event already in flight during unsubscribe preserves the socket and pending command", async () => {
  const sessionID = "ses_a"
  let generation = 0
  const f = transportFixture({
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
