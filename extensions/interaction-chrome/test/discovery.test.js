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

    expect(await discover()).toBe("http://127.0.0.1:43094")
    expect(await discover()).toBe("http://127.0.0.1:43094")
    expect(api.calls).toEqual([{ host: nativeHost, message: { method } }])
  })

  test("a missing host, an error or a non-loopback address discovers nothing", async () => {
    for (const response of [
      () => Promise.reject(new Error("Specified native messaging host not found.")),
      { error: "unavailable" },
      {},
      { address: "http://10.0.0.5:43094" },
      { address: "not a url" },
    ]) {
      const api = fakeApi(response)
      expect(await createDiscovery(api)()).toBeUndefined()
    }
  })
})