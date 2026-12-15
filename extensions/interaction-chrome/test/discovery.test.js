import { describe, expect, test } from "bun:test"

import { createDiscovery, method, nativeHost, pair } from "../discovery.js"

function fakeApi(response) {
  const calls = []
  return {
    calls,
    runtime: {
      sendNativeMessage(host, message) {
        calls.push({ host, message })
        return typeof response === "function" ? response() : Promise.resolve(response)
      },
    },
  }
}

describe("service discovery", () => {
  test("shares simultaneous native discovery requests", async () => {
    const api = fakeApi({ address: "http://127.0.0.1:43094", channel: "latest" })
    const discover = createDiscovery(api)

    expect(await Promise.all([discover(), discover()])).toEqual(Array(2).fill({ address: "http://127.0.0.1:43094", serviceChannel: "latest" }))
    expect(api.calls).toEqual([{ host: nativeHost, message: { method } }])
  })

  test("refreshes a failed lookup and follows port changes without overlapping requests", async () => {
    const replies = [undefined, { address: "http://127.0.0.1:43094" }, { address: "http://127.0.0.1:43095" }]
    const api = fakeApi(async () => replies.shift())
    const discover = createDiscovery(api)
    expect(await discover()).toEqual({ error: "hostError" })
    expect((await Promise.all([discover(), discover()])).map((item) => item?.address)).toEqual(["http://127.0.0.1:43094", "http://127.0.0.1:43094"])
    expect((await discover())?.address).toBe("http://127.0.0.1:43095")
    expect(api.calls).toHaveLength(3)
  })

  test.each([
    ["missing registration", () => Promise.reject(new Error("Specified native messaging host not found.")), "hostMissing"],
    ["host launch failure", () => Promise.reject(new Error("Failed to start native messaging host.")), "hostError"],
    ["unknown native error", () => Promise.reject(new Error("private diagnostic")), "hostError"],
    ["unavailable service", { error: "unavailable" }, "unavailable"],
    ["unknown reply error", { error: "private diagnostic", address: "http://127.0.0.1:43094" }, "hostError"],
    ["empty reply", {}, "hostError"],
    ["remote address", { address: "http://10.0.0.5:43094" }, "hostError"],
    ["invalid address", { address: "not a url" }, "hostError"],
    ["invalid port", { address: "http://127.0.0.1:99999" }, "hostError"],
  ])("%s returns only the safe failure category", async (_, response, error) => {
    const api = fakeApi(response)
    expect(await createDiscovery(api)()).toEqual({ error })
    expect(await pair(api)).toEqual({ error })
    expect(api.calls).toEqual([method, "profile.connect"].map((method) => ({ host: nativeHost, message: { method } })))
  })
})
test("worker follows the paired service on reconnect and never restores a rejected link", async () => {
  const original = { chrome: globalThis.chrome, WebSocket: globalThis.WebSocket }
  const sockets = []
  const alarms = []
  const messages = []
  const getURL = (path) => `chrome-extension://fixture/${path}`
  const scheduled = new Map()
  const event = { addListener() {} }
  const profileID = "p".repeat(43)
  const credential = "c".repeat(43)
  const stored = { connection: { address: "http://127.0.0.1:42188", profileID, credential } }
  let service = { channel: "latest", address: "http://127.0.0.1:43094" }
  const api = fakeApi(async () => {
    if (service instanceof Error) throw service
    return service
  })
  globalThis.chrome = {
    runtime: { ...api.runtime, id: "fixture", onStartup: event, onInstalled: event, getURL, onMessage: { addListener: (callback) => messages.push(callback) } },
    tabs: { query: async () => [{ id: 1, windowId: 7 }], onActivated: event, onUpdated: event, onCreated: event, onRemoved: event, onMoved: event, onDetached: event, onAttached: event, onReplaced: event },
    debugger: { onEvent: event, onDetach: event },
    tabGroups: { onUpdated: event, onRemoved: event },
    alarms: {
      onAlarm: { addListener: (callback) => alarms.push(callback) },
      get: (name) => scheduled.get(name),
      create: (name, options) => scheduled.set(name, options),
      clear: (name) => scheduled.delete(name),
    },
    storage: { local: { get: async (key) => ({ [key]: stored[key] }), set: async (values) => Object.assign(stored, values) } },
  }
  globalThis.WebSocket = class extends EventTarget {
    static OPEN = 1
    readyState = 1
    sent = []
    constructor(url) {
      super()
      this.url = url.href
      sockets.push(this)
    }
    send(text) { this.sent.push(JSON.parse(text)) }
    close(code = 1006) { this.dispatchEvent(Object.assign(new Event("close"), { code })) }
  }
  const tick = () => new Promise((resolve) => setImmediate(resolve))
  const wake = async () => {
    alarms[0]({ name: "ycoding-reconnect" })
    await tick()
  }
  try {
    await import(`../service-worker.js?test=${crypto.randomUUID()}`)
    await tick()
    expect(sockets).toHaveLength(1)
    expect(scheduled.get("ycoding-reconnect")).toEqual({ periodInMinutes: 0.5 })
    async function authenticate(socket) {
      expect(socket.url).toBe(`${service.address.replace("http:", "ws:")}/api/interaction/chrome/connect`)
      socket.dispatchEvent(new Event("open"))
      expect(socket.sent).toEqual([{ type: "authenticate", extensionID: "fixture", profileID, credential, version: 2 }])
      socket.dispatchEvent(new MessageEvent("message", { data: JSON.stringify({ type: "authenticated", version: 2 }) }))
      await tick()
      expect(stored.connection).toEqual({ address: service.address, serviceChannel: service.channel, profileID, credential })
    }
    await authenticate(sockets[0])
    sockets[0].close()
    await tick()
    service = { address: "http://127.0.0.1:43095", channel: "beta" }
    await wake()
    expect(sockets).toHaveLength(1)
    service = undefined
    await wake()
    expect(sockets).toHaveLength(1)
    service = { address: "http://127.0.0.1:43095", channel: "latest" }
    await wake()
    expect(sockets).toHaveLength(2)
    await authenticate(sockets[1])
    sockets[1].close(4401)
    await tick()
    await wake()
    expect(scheduled.size).toBe(0)
    expect(stored.connection).toEqual({ address: service.address })
    expect(sockets).toHaveLength(2)
    expect(api.calls).toEqual(Array(4).fill({ host: nativeHost, message: { method } }))
    const local = (type, page, scope) => new Promise((resolve) => messages[0]({ type, windowId: 7, scope }, { id: "fixture", url: getURL(page) }, resolve))
    const connect = (page) => local("connect", page, "owned")
    expect(await local("connect", "popup.html")).toEqual({ ok: false, code: "invalid" })
    expect(await connect("panel.html")).toEqual({ ok: false, code: "invalid" })
    const available = { ...service, profileID: "n".repeat(43) }
    for (const [reply, status] of [
      [new Error("Specified native messaging host not found."), "hostMissing"],
      [{ error: "unavailable" }, "unavailable"],
      [service, "hostError"],
    ]) {
      service = reply
      expect(await connect("popup.html")).toEqual({ ok: true, status })
      expect(sockets).toHaveLength(2)
      expect(stored.connection).toEqual({ address: available.address })
    }
    service = available
    for (const [opened, code, status] of [[false, 1006, "unreachable"], [true, 1006, "handshakeError"], [true, 4401, "denied"], [true, 4409, "busy"]]) {
      expect(await connect("popup.html")).toEqual({ ok: true, status: "enrolling" })
      const socket = sockets.at(-1)
      if (opened) socket.dispatchEvent(new Event("open"))
      socket.close(code)
      expect(await local("status", "popup.html")).toMatchObject({ status, authorized: false, active: [], pending: [] })
      expect(scheduled.size).toBe(0)
    }
    expect(await connect("popup.html")).toEqual({ ok: true, status: "enrolling" })
    expect(api.calls.slice(4)).toEqual(Array(8).fill({ host: nativeHost, message: { method: "profile.connect" } }))
    expect(sockets).toHaveLength(7)
    const socket = sockets.at(-1)
    socket.dispatchEvent(new Event("open"))
    expect(socket.sent).toEqual([{ type: "enroll", profileID: service.profileID, profileLabel: "Chrome", version: 2 }])
    socket.dispatchEvent(new MessageEvent("message", { data: JSON.stringify({ type: "authenticated", version: 2, credential }) }))
    await tick()
    expect(stored.connection).toEqual({ address: service.address, serviceChannel: service.channel, profileID: service.profileID, credential, routine: "owned-v1" })
    expect(await local("status", "popup.html")).toMatchObject({ status: "connected", authorized: true, active: [], pending: [] })
  } finally {
    sockets.at(-1)?.close(4401)
    await tick()
    Object.assign(globalThis, original)
  }
})

test("Connect uses only the profile ID returned by the native host", async () => {
  const service = { address: "http://127.0.0.1:42889", channel: "latest", profileID: "x".repeat(43) }
  const api = fakeApi(service)
  expect(await pair(api)).toEqual({ address: service.address, serviceChannel: "latest", profileID: service.profileID })
  expect(api.calls).toEqual([{ host: nativeHost, message: { method: "profile.connect" } }])
  for (const reply of [{ ...service, profileID: undefined }, { ...service, address: "https://example.org" }, {}])
    expect(await pair(fakeApi(reply))).toEqual({ error: "hostError" })
})
