import { describe, expect, test } from "bun:test"

import { createDiscovery, method, nativeHost } from "../discovery.js"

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
  test("asks the native host once and reuses the address", async () => {
    const api = fakeApi({ address: "http://127.0.0.1:43094", channel: "latest" })
    const discover = createDiscovery(api)

    expect(await discover()).toEqual({ address: "http://127.0.0.1:43094", serviceChannel: "latest" })
    expect(await discover()).toEqual({ address: "http://127.0.0.1:43094", serviceChannel: "latest" })
    expect(api.calls).toEqual([{ host: nativeHost, message: { method } }])
  })

  test("refreshes a failed lookup and follows port changes without overlapping requests", async () => {
    const replies = [undefined, { address: "http://127.0.0.1:43094" }, { address: "http://127.0.0.1:43095" }]
    const api = fakeApi(async () => replies.shift())
    const discover = createDiscovery(api)
    expect(await discover()).toBeUndefined()
    expect((await Promise.all([discover(true), discover(true)])).map((item) => item?.address)).toEqual(["http://127.0.0.1:43094", "http://127.0.0.1:43094"])
    expect((await discover(true))?.address).toBe("http://127.0.0.1:43095")
    expect(api.calls).toHaveLength(3)
  })

  test("a missing host, an error or a non-loopback address discovers nothing", async () => {
    for (const response of [
      () => Promise.reject(new Error("Specified native messaging host not found.")),
      { error: "unavailable" },
      {},
      { address: "http://10.0.0.5:43094" },
      { address: "not a url" },
      { address: "http://127.0.0.1:99999" },
    ]) {
      const api = fakeApi(response)
      expect(await createDiscovery(api)()).toBeUndefined()
    }
  })
})
test("worker follows the paired service on reconnect and never restores a rejected link", async () => {
  const original = { chrome: globalThis.chrome, WebSocket: globalThis.WebSocket }
  const sockets = []
  const alarms = []
  const scheduled = new Map()
  const event = { addListener() {} }
  const profileID = "p".repeat(43)
  const credential = "c".repeat(43)
  const stored = { connection: { address: "http://127.0.0.1:42188", profileID, credential } }
  let service = { channel: "latest", address: "http://127.0.0.1:43094" }
  const api = fakeApi(async () => service)
  globalThis.chrome = {
    runtime: { ...api.runtime, id: "fixture", onStartup: event, onInstalled: event, onMessage: event },
    tabs: { onActivated: event, onUpdated: event, onCreated: event, onRemoved: event, onDetached: event, onAttached: event, onReplaced: event },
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
    service.channel = "latest"
    await wake()
    expect(sockets).toHaveLength(2)
    await authenticate(sockets[1])
    sockets[1].close(4401)
    await tick()
    await wake()
    expect(scheduled.size).toBe(0)
    expect(stored.connection).toEqual({ address: service.address })
    expect(sockets).toHaveLength(2)
    expect(api.calls).toEqual(Array(3).fill({ host: nativeHost, message: { method } }))
  } finally {
    sockets.at(-1)?.close(4401)
    await tick()
    Object.assign(globalThis, original)
  }
})
