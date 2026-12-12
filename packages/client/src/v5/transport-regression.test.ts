import { expect, test } from "bun:test"
import { ScriptedPeer } from "../../test/fixture/v5-peer.js"
import { make, resendUnsent } from "./index.js"

test.each([
  { type: "close", code: 1002, native: true, reason: "Socket closed (code 1002)" },
  { type: "close", code: 1012, reason: "Socket closed (code 1012)" },
  { type: "error", code: 1012, reason: "Socket disconnected" },
  { type: "close", code: 999, reason: "Socket disconnected" },
  { type: "close", code: 5000, reason: "Socket disconnected" },
  { type: "close", code: 1012.5, reason: "Socket disconnected" },
])("$type with code $code reports only safe socket detail", async ({ type, code, native, reason }) => {
  const peer = new ScriptedPeer()
  const client = make({ connect: () => peer.socket })
  try {
    peer.socket.open()
    await client.transport.ready()
    const readArrived = peer.nextRequest()
    const read = client.session.list({ limit: 10 }).catch((error: unknown) => error)
    await readArrived
    const mutationArrived = peer.nextRequest()
    const mutation = client.session.rename({ sessionID: "ses_close", title: "Rename" }).catch((error: unknown) => error)
    await mutationArrived

    const detail = { code, reason: "private peer detail" }
    peer.socket.dispatchEvent(native ? new CloseEvent(type, detail) : Object.assign(new Event(type), detail))

    const outcomes = await Promise.all([read, mutation])
    expect(outcomes[0]).toMatchObject({ status: "unknown", reason, resendable: true })
    expect(outcomes[1]).toMatchObject({ status: "unknown", reason, resendable: false })
    expect(JSON.stringify(outcomes)).not.toContain("private peer detail")
  } finally {
    client.transport.close()
  }
})

test("requests issued before Ready keep their order with one available request slot", async () => {
  const peer = new ScriptedPeer("connection-1", { pendingRequests: 1 })
  const connecting = Promise.withResolvers<void>()
  const client = make({
    connect: () => {
      connecting.resolve()
      return peer.socket
    },
    budgets: { pendingRequests: 1 },
  })
  const sessionIDs = ["ses_first", "ses_second", "ses_third"]
  try {
    const arrival = peer.nextRequest()
    const requests = sessionIDs.map((sessionID) => client.form.list({ sessionID }).catch((error: unknown) => error))
    await connecting.promise
    peer.socket.open()
    const held = await arrival
    expect(peer.requests).toHaveLength(1)
    peer.onRequest = (request) => peer.reject(request)
    peer.reject(held)
    expect(await Promise.all(requests)).toEqual(
      sessionIDs.map(() => expect.objectContaining({ _tag: "InvalidRequestError" })),
    )
    expect(peer.requests.map((request) => request.request.scope?.target)).toEqual(
      sessionIDs.map((value) => ({ case: "form", value })),
    )
  } finally {
    client.transport.close()
  }
})

test("an admitted read waits for its closed transport to change before retrying", async () => {
  const first = new ScriptedPeer()
  const next = new ScriptedPeer("connection-2")
  let connections = 0
  const client = make({ connect: () => (connections++ === 0 ? first : next).socket })
  const checked = Promise.withResolvers<void>()
  let closedChecks = 0
  const resilient = resendUnsent(() => client, {
    reconnected: () => {
      if (client.transport.state === "closed" && ++closedChecks > 1)
        throw new Error("Reconnect checked again before the transport changed")
      return client.transport.ready()
    },
    revision: (target) => target.transport.sourceEpoch,
    admit: () => {
      checked.resolve()
      return true
    },
  })
  try {
    first.socket.open()
    await client.transport.ready()
    const arrival = first.nextRequest()
    const read = resilient.session.list({ limit: 10 }).catch((error: unknown) => error)
    await arrival
    first.socket.close()
    await checked.promise
    await new Promise<void>((resolve) => setImmediate(resolve))
    expect(closedChecks).toBe(1)

    next.onRequest = (request) => next.reject(request)
    const ready = client.transport.reconnect()
    next.socket.open()
    await ready
    expect(await read).toMatchObject({ _tag: "InvalidRequestError" })
    expect([first, next].map((peer) => peer.requests.map((request) => request.operation.diagnosticName))).toEqual([
      ["session.list"],
      ["session.list"],
    ])
  } finally {
    client.transport.close()
  }
})
