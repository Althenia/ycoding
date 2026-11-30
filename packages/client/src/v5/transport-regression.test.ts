import { expect, test } from "bun:test"
import { ScriptedPeer } from "../../test/fixture/v5-peer.js"
import { make, resendUnsent } from "./index.js"

test.each([
  { moq: 1002, reason: "Socket closed (code 1002)" },
  { moq: 1012, reason: "Socket closed (code 1012)" },
  { moq: 4401, reason: "Socket closed (code 4401)" },
  { moq: 5000, reason: "Socket disconnected" },
  { socket: "close", reason: "Socket disconnected" },
  { socket: "error", reason: "Socket disconnected" },
])("a peer close $moq $socket reports only safe socket detail", async ({ moq, socket, reason }) => {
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

    if (moq !== undefined) peer.terminate(moq, "private peer detail")
    else peer.socket.dispatchEvent(Object.assign(new Event(socket), { code: 4401, reason: "private peer detail" }))

    const outcomes = await Promise.all([read, mutation])
    expect(outcomes[0]).toMatchObject({ status: "unknown", reason, resendable: true })
    expect(outcomes[1]).toMatchObject({ status: "unknown", reason, resendable: false })
    expect(JSON.stringify(outcomes)).not.toContain("private peer detail")
  } finally {
    client.transport.close()
  }
})

test("a server that does not select the MoQ subprotocol is refused before any message is sent", async () => {
  const peer = new ScriptedPeer()
  peer.socket.protocol = ""
  const client = make({ connect: () => peer.socket })
  try {
    const read = client.health.get().catch((error: unknown) => error)
    peer.socket.open()
    expect(await read).toMatchObject({ status: "protocol", reason: "Server did not select the MoQ subprotocol" })
    expect(client.transport.state).toBe("closed")
    expect(peer.messages).toEqual([])
    expect(peer.requests).toEqual([])
  } finally {
    client.transport.close()
  }
})

test("v5 starts only after the MoQ session is ready and earlier work keeps its order", async () => {
  const peer = new ScriptedPeer()
  const held: Uint8Array[] = []
  const transmit = peer.socket.transmit.bind(peer.socket)
  peer.socket.transmit = (bytes) => held.push(bytes)
  const client = make({ connect: () => peer.socket, budgets: { pendingRequests: 3 } })
  const sessionIDs = ["ses_first", "ses_second", "ses_third"]
  try {
    const requests = sessionIDs.map((sessionID) => client.form.list({ sessionID }).catch((error: unknown) => error))
    peer.socket.open()
    await new Promise<void>((resolve) => setImmediate(resolve))
    expect(peer.messages.length).toBeGreaterThan(0)
    expect(held.length).toBeGreaterThan(0)
    expect(peer.connection.state).toBe("hello")
    expect(client.transport.state).not.toBe("established")

    peer.onRequest = (request) => peer.reject(request)
    peer.socket.transmit = transmit
    held.splice(0).forEach(transmit)
    await client.transport.ready()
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
