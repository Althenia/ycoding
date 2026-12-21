import { Database } from "bun:sqlite"
import { expect, jest, mock, test } from "bun:test"
import type { WorkerEnv } from "../src/env"
import { createNoticeStorage } from "./notice-storage"

const moqSubprotocol = "qmux-01.moqt-16"

mock.module("cloudflare:workers", () => ({
  DurableObject: class {
    constructor(readonly ctx: DurableObjectState, readonly env: WorkerEnv) {}
  },
}))

const { DeviceRelay } = await import("../src/relay/durable-object")

type RelayProtocol = 4 | 5

type SocketHandle = {
  readonly socket: WebSocket & { readyState: number }
  readonly closes: { readonly code: number; readonly reason: string }[]
}

function makeFakeSocket(initialAttachment?: unknown): SocketHandle {
  let attachment: unknown = initialAttachment === undefined ? undefined : structuredClone(initialAttachment)
  const closes: { code: number; reason: string }[] = []
  const socket = {
    readyState: WebSocket.OPEN,
    serializeAttachment: (value: unknown) => { attachment = structuredClone(value) },
    deserializeAttachment: () => structuredClone(attachment),
    send: () => undefined,
    close: (code: number, reason: string) => {
      if (socket.readyState === WebSocket.CLOSED) return
      closes.push({ code, reason })
      socket.readyState = WebSocket.CLOSED
    },
  } as unknown as WebSocket & { readyState: number }
  return { socket, closes }
}

function createRelayFixture(
  protocol: RelayProtocol,
  ownerID: string,
  deviceID: string,
  seeded: readonly { readonly handle: SocketHandle; readonly tags: readonly string[] }[] = [],
) {
  const db = new Database(":memory:")
  const name = protocol === 5 ? `v5:${ownerID}:${deviceID}` : `${ownerID}:${deviceID}`
  const id = { name, equals: (other: { name: string }) => other.name === name }
  const sockets = new Map<WebSocket, readonly string[]>(seeded.map(({ handle, tags }) => [handle.socket, tags]))
  const activeSockets: SocketHandle[] = seeded.map(({ handle }) => handle)
  let nextSocket: WebSocket | undefined
  let heldRead: { readonly sessionID: string; readonly wait: () => Promise<void> } | undefined
  let alarm: number | undefined

  const publicKey = JSON.stringify({ kty: "EC", crv: "P-256", x: "A".repeat(43), y: "A".repeat(43) })
  const lookup = async (query: string, value: string) => {
    const browser = query === "SELECT id, user_id, created_at, expires_at, revoked_at FROM browser_session WHERE id = ?"
    if (!browser && query !== "SELECT id, user_id, name, alias, public_key_jwk, key_algorithm, created_at, last_seen_at, revoked_at FROM device WHERE id = ?")
      throw new Error(`Unexpected D1 query: ${query}`)
    if (browser && heldRead?.sessionID === value) {
      const read = heldRead
      heldRead = undefined
      await read.wait()
    }
    const row = browser
      ? { id: value, user_id: ownerID, created_at: Date.now(), expires_at: Date.now() + 7_200_000, revoked_at: null }
      : { id: deviceID, user_id: ownerID, name: "Device", alias: null, public_key_jwk: publicKey,
          created_at: Date.now(), last_seen_at: null, revoked_at: null }
    return { results: [row], meta: { rows_read: 1, rows_written: 0 } }
  }

  const ctx = {
    id,
    acceptWebSocket: (socket: WebSocket, tags: string[]) => { sockets.set(socket, tags) },
    getWebSockets: (tag?: string) => [...sockets].filter(([, tags]) => !tag || tags.includes(tag)).map(([socket]) => socket),
    setWebSocketAutoResponse: () => undefined,
    blockConcurrencyWhile: (operation: () => Promise<unknown>) => operation(),
    waitUntil: () => undefined,
    storage: {
      ...createNoticeStorage(db),
      get: async () => undefined,
      put: async () => undefined,
      delete: async () => undefined,
      setAlarm: async (at: number) => { alarm = at },
      deleteAlarm: async () => { alarm = undefined },
      getAlarm: async () => alarm ?? null,
    },
  } as unknown as DurableObjectState

  const env = {
    PREVIEW_ORIGINS: "",
    DEVICE_RELAY: {
      idFromName: (targetName: string) => ({ name: targetName, equals: (other: { name: string }) => other.name === targetName }),
      getByName: () => ({ fetch: async () => new Response(null, { status: 204 }) }),
    },
    DB: { prepare: (query: string) => ({ bind: (value: string) => ({ all: () => lookup(query, value) }) }) },
  } as unknown as WorkerEnv

  const relay = new DeviceRelay(ctx, env)

  const upgradeClient = (overrides: { readonly ownerID?: string; readonly deviceID?: string; readonly browserSessionID?: string } = {}) => {
    const handle = makeFakeSocket()
    activeSockets.push(handle)
    nextSocket = handle.socket
    const path = protocol === 5 ? "/moq/v5/client" : "/ws/v4/client"
    const headers: Record<string, string> = {
      upgrade: "websocket",
      "x-ycoding-protocol": String(protocol),
      "x-ycoding-role": "client",
      "x-ycoding-owner": overrides.ownerID ?? ownerID,
      "x-ycoding-device": overrides.deviceID ?? deviceID,
      "x-ycoding-browser-session": overrides.browserSessionID ?? `ses_${ownerID}`,
      "x-ycoding-credential-expires-at": String(Date.now() + 60_000),
      ...(protocol === 5 ? { "sec-websocket-protocol": moqSubprotocol } : {}),
    }
    const response = relay.fetch(new Request(`https://relay.internal${path}`, { headers }))
    return { handle, response }
  }

  const closeDevice = (extraHeaders: Record<string, string> = {}) =>
    relay.fetch(new Request(`https://relay.internal${protocol === 5 ? "/_ycoding/v5" : "/_ycoding"}/close-device`, {
      method: "POST",
      headers: { "x-ycoding-internal": "1", ...extraHeaders },
    }))

  const holdNextBrowserRead = (sessionID: string) => {
    const entered = Promise.withResolvers<void>()
    const release = Promise.withResolvers<void>()
    heldRead = { sessionID, wait: () => { entered.resolve(); return release.promise } }
    return { entered: entered.promise, release: release.resolve }
  }

  return {
    relay,
    upgradeClient,
    closeDevice,
    holdNextBrowserRead,
    nextSocket: () => nextSocket,
    sockets: () => [...sockets.keys()],
    activeSockets,
    close: () => db.close(),
  }
}

async function withRelayGlobals(run: (bindPair: (socket: () => WebSocket | undefined) => void) => Promise<void>) {
  const originalPair = globalThis.WebSocketPair
  const originalResponsePair = globalThis.WebSocketRequestResponsePair
  let currentSocket: () => WebSocket | undefined = () => undefined
  jest.useFakeTimers()
  jest.setSystemTime(new Date(1_000_000))
  globalThis.WebSocketPair = class {
    0 = currentSocket()!
    1 = currentSocket()!
  } as typeof WebSocketPair
  globalThis.WebSocketRequestResponsePair = class {
    constructor(readonly request: string, readonly response: string) {}
  }
  try {
    await run((getter) => { currentSocket = getter })
  } finally {
    globalThis.WebSocketPair = originalPair
    globalThis.WebSocketRequestResponsePair = originalResponsePair
    jest.useRealTimers()
  }
}

test.each([4, 5] as const)("v%i DeviceRelay refuses a client upgrade whose owner or device does not match ctx.id", async (protocol) => {
  await withRelayGlobals(async (bindPair) => {
    const fixture = createRelayFixture(protocol, "usr_target", "dev_target")
    bindPair(fixture.nextSocket)
    try {
      const wrongOwner = await fixture.upgradeClient({ ownerID: "usr_other", deviceID: "dev_target" }).response
      expect(wrongOwner.status).toBe(400)
      const wrongDevice = await fixture.upgradeClient({ ownerID: "usr_target", deviceID: "dev_other" }).response
      expect(wrongDevice.status).toBe(400)
      expect(fixture.sockets()).toEqual([])
    } finally {
      fixture.close()
    }
  })
})

test.each([4, 5] as const)("v%i close-device refuses mismatched ctx.id target headers without closing live sockets", async (protocol) => {
  await withRelayGlobals(async (bindPair) => {
    const fixture = createRelayFixture(protocol, "usr_target", "dev_target")
    bindPair(fixture.nextSocket)
    try {
      const live = fixture.upgradeClient({ browserSessionID: "ses_usr_target" })
      expect((await live.response).status).toBe(101)
      const mismatched = await fixture.closeDevice({ "x-ycoding-owner": "usr_other", "x-ycoding-device": "dev_target" })
      expect(mismatched.status).toBe(400)
      jest.advanceTimersByTime(300)
      expect(live.handle.socket.readyState).toBe(WebSocket.OPEN)
      expect(live.handle.closes).toEqual([])
    } finally {
      fixture.close()
    }
  })
})

test("v4 close-device isolates mode and ctx.id: leaves v5 sockets, v5 attachment sockets, and foreign v4 sockets open", async () => {
  await withRelayGlobals(async (bindPair) => {
    const v5Socket = makeFakeSocket({
      identity: {
        connectionID: "conn_v5_same",
        role: "client",
        ownerID: "usr_target",
        deviceID: "dev_target",
        browserSessionID: "ses_v5",
        credentialExpiresAt: Date.now() + 60_000,
      },
      carrier: { pending: false },
    })
    const v5Attachment = makeFakeSocket("transfer_1")
    const foreignV4 = makeFakeSocket({
      connectionID: "conn_v4_foreign",
      role: "client",
      ownerID: "usr_other",
      deviceID: "dev_other",
      browserSessionID: "ses_other",
      credentialExpiresAt: Date.now() + 60_000,
      subscriptions: [],
      noticesSubscribed: false,
      priority: "interactive",
      pending: [],
    })
    const fixture = createRelayFixture(4, "usr_target", "dev_target", [
      { handle: v5Socket, tags: ["v5", "client", "conn_v5_same"] },
      { handle: v5Attachment, tags: ["v5-moq-attachment"] },
      { handle: foreignV4, tags: ["v4", "client", "conn_v4_foreign"] },
    ])
    bindPair(fixture.nextSocket)
    try {
      const target = fixture.upgradeClient({ browserSessionID: "ses_usr_target" })
      expect((await target.response).status).toBe(101)

      const closed = await fixture.closeDevice({ "x-ycoding-owner": "usr_target", "x-ycoding-device": "dev_target" })
      expect(closed.status).toBe(204)

      expect(target.handle.socket.readyState).toBe(WebSocket.CLOSED)
      expect(target.handle.closes[0]?.code).toBe(4401)
      expect(v5Socket.socket.readyState).toBe(WebSocket.OPEN)
      expect(v5Socket.closes).toEqual([])
      expect(v5Attachment.socket.readyState).toBe(WebSocket.OPEN)
      expect(v5Attachment.closes).toEqual([])
      expect(foreignV4.socket.readyState).toBe(WebSocket.OPEN)
      expect(foreignV4.closes).toEqual([])
    } finally {
      fixture.close()
    }
  })
})

test("v5 startup and close-device isolate mode and ctx.id: leave v4 sockets and foreign v5 sockets open", async () => {
  await withRelayGlobals(async (bindPair) => {
    const v4Socket = makeFakeSocket({
      connectionID: "conn_v4_same",
      role: "client",
      ownerID: "usr_target",
      deviceID: "dev_target",
      browserSessionID: "ses_v4",
      credentialExpiresAt: Date.now() + 60_000,
      subscriptions: [],
      noticesSubscribed: false,
      priority: "interactive",
      pending: [],
    })
    const foreignV5 = makeFakeSocket({
      identity: {
        connectionID: "conn_v5_foreign",
        role: "client",
        ownerID: "usr_other",
        deviceID: "dev_other",
        browserSessionID: "ses_other",
        credentialExpiresAt: Date.now() + 60_000,
      },
      carrier: { pending: false },
    })
    const fixture = createRelayFixture(5, "usr_target", "dev_target", [
      { handle: v4Socket, tags: ["v4", "client", "conn_v4_same"] },
      { handle: foreignV5, tags: ["v5", "client", "conn_v5_foreign"] },
    ])
    bindPair(fixture.nextSocket)
    try {
      expect(v4Socket.socket.readyState).toBe(WebSocket.OPEN)
      expect(v4Socket.closes).toEqual([])
      expect(foreignV5.socket.readyState).toBe(WebSocket.OPEN)
      expect(foreignV5.closes).toEqual([])

      const target = fixture.upgradeClient({ browserSessionID: "ses_usr_target" })
      expect((await target.response).status).toBe(101)

      const closed = await fixture.closeDevice({ "x-ycoding-owner": "usr_target", "x-ycoding-device": "dev_target" })
      expect(closed.status).toBe(204)
      jest.advanceTimersByTime(300)

      expect(target.handle.socket.readyState).toBe(WebSocket.CLOSED)
      expect(target.handle.closes[0]?.code).toBe(4403)
      expect(v4Socket.socket.readyState).toBe(WebSocket.OPEN)
      expect(v4Socket.closes).toEqual([])
      expect(foreignV5.socket.readyState).toBe(WebSocket.OPEN)
      expect(foreignV5.closes).toEqual([])
    } finally {
      fixture.close()
    }
  })
})

test.each([4, 5] as const)("v%i close-device closes a client whose attach is still awaiting D1 authorization", async (protocol) => {
  await withRelayGlobals(async (bindPair) => {
    const fixture = createRelayFixture(protocol, "usr_target", "dev_target")
    bindPair(fixture.nextSocket)
    try {
      const hold = fixture.holdNextBrowserRead("ses_usr_target")
      const upgrading = fixture.upgradeClient({ browserSessionID: "ses_usr_target" })
      await hold.entered
      const closed = await fixture.closeDevice()
      expect(closed.status).toBe(204)
      hold.release()
      const response = await upgrading.response
      jest.advanceTimersByTime(300)
      expect(response.status).toBe(401)
      expect(upgrading.handle.socket.readyState).toBe(WebSocket.CLOSED)
      expect(upgrading.handle.closes[0]?.code).toBe(protocol === 5 ? 4403 : 4401)
    } finally {
      fixture.close()
    }
  })
})

test.each([4, 5] as const)("v%i close-device closes only the target device socket and leaves an unrelated client open", async (protocol) => {
  await withRelayGlobals(async (bindPair) => {
    const target = createRelayFixture(protocol, "usr_target", "dev_target")
    const unrelated = createRelayFixture(protocol, "usr_other", "dev_other")
    try {
      bindPair(target.nextSocket)
      const targetUpgrade = target.upgradeClient({ browserSessionID: "ses_usr_target" })
      expect((await targetUpgrade.response).status).toBe(101)

      bindPair(unrelated.nextSocket)
      const unrelatedUpgrade = unrelated.upgradeClient({ browserSessionID: "ses_usr_other" })
      expect((await unrelatedUpgrade.response).status).toBe(101)

      expect((await target.closeDevice()).status).toBe(204)
      jest.advanceTimersByTime(300)

      expect(targetUpgrade.handle.socket.readyState).toBe(WebSocket.CLOSED)
      expect(targetUpgrade.handle.closes[0]?.code).toBe(protocol === 5 ? 4403 : 4401)
      expect(unrelatedUpgrade.handle.socket.readyState).toBe(WebSocket.OPEN)
      expect(unrelatedUpgrade.handle.closes).toEqual([])
    } finally {
      target.close()
      unrelated.close()
    }
  })
})
