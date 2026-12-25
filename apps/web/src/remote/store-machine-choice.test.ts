import { describe, expect, test } from "bun:test"
import { createRemoteStore } from "./store"
import type { RemoteStoreOptions } from "./store"

type Machine = { readonly id: string; readonly online: boolean; readonly status?: "active" | "revoked" }

function harness(chosen: string, answers: ReadonlyArray<ReadonlyArray<Machine>>) {
  const connected: string[] = []
  const stored = new Map<string, string>()
  const storage = { getItem: (key: string) => stored.get(key) ?? null, setItem: (key: string, value: string) => void stored.set(key, value) }
  let reads = 0
  const open = () => createRemoteStore({
    http: {
      me: async () => {
        const devices = answers[Math.min(reads, answers.length - 1)]!
        reads += 1
        return { ok: true, value: { user: { id: "usr_1" }, session: { expiresAt: 10_000_000 }, devices: devices.map((device) => ({ name: device.id, status: "active", ...device })) } }
      },
    } as unknown as RemoteStoreOptions["http"],
    createTransport: (deviceID) => {
      connected.push(deviceID)
      return { status: () => ({ kind: "connecting" }), connect: () => {}, disconnect: () => {}, dispose: () => {}, close: () => {} } as unknown as ReturnType<RemoteStoreOptions["createTransport"]>
    },
    schedule: () => () => {},
    storage,
  })
  const first = open()
  first.connect(chosen)
  first.dispose()
  connected.length = 0
  return { open, connected }
}

describe("a browser that already chose a machine", () => {
  test("uses it again after a reload", async () => {
    const f = harness("dev_2", [[{ id: "dev_1", online: true }, { id: "dev_2", online: true }]])
    const store = f.open()
    await store.load()
    expect(f.connected).toEqual(["dev_2"])
    store.dispose()
  })

  test("says the chosen machine is offline instead of switching to another one", async () => {
    const f = harness("dev_2", [[{ id: "dev_1", online: true }, { id: "dev_2", online: false }]])
    const store = f.open()
    await store.load()
    expect(f.connected).toEqual([])
    expect(store.state().activeDeviceID).toBe("dev_2")
    expect(store.state().connection.kind).toBe("offline")
    store.dispose()
  })

  for (const [name, devices] of [
    ["revoked", [{ id: "dev_1", online: true }, { id: "dev_2", online: false, status: "revoked" as const }]],
    ["removed", [{ id: "dev_1", online: true }]],
  ] as const)
    test(`never switches by itself once the chosen machine is ${name}`, async () => {
      const f = harness("dev_2", [devices])
      const store = f.open()
      await store.load()
      await store.load()
      expect(f.connected).toEqual([])
      expect(store.state().connection.kind).toBe("no-device-selected")
      expect(store.state().notice).toBe("The machine you chose is no longer paired with this account. Choose a machine.")
      store.dispose()
    })
})
