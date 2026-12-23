import { describe, expect, test } from "bun:test"
import { createRemoteStore } from "./store"
import type { RemoteStoreOptions } from "./store"

const settle = () => new Promise((resolve) => setTimeout(resolve, 0))

function harness(answers: ReadonlyArray<ReadonlyArray<{ readonly id: string; readonly online: boolean }>>) {
  const scheduled = new Set<() => void>()
  const connected: string[] = []
  let reads = 0
  const store = createRemoteStore({
    http: {
      me: async () => {
        const devices = answers[Math.min(reads, answers.length - 1)]!
        reads += 1
        return {
          ok: true,
          value: {
            user: { id: "usr_1" },
            session: { expiresAt: 10_000_000 },
            devices: devices.map((device) => ({ ...device, name: "Studio", status: "active" })),
          },
        }
      },
    } as unknown as RemoteStoreOptions["http"],
    createTransport: (deviceID) => {
      connected.push(deviceID)
      return {
        status: () => ({ kind: "connecting" }),
        connect: () => {},
        disconnect: () => {},
        dispose: () => {},
        close: () => {},
      } as unknown as ReturnType<RemoteStoreOptions["createTransport"]>
    },
    schedule: (callback) => {
      scheduled.add(callback)
      return () => void scheduled.delete(callback)
    },
    storage: { getItem: () => null, setItem: () => {} },
  })
  const elapse = async () => {
    const due = [...scheduled]
    scheduled.clear()
    due.forEach((callback) => callback())
    await settle()
    await settle()
  }
  return { store, connected, elapse, reads: () => reads }
}

describe("a page opened before any machine is reachable", () => {
  test("connects when the machine is enrolled and comes online", async () => {
    const f = harness([[], [{ id: "dev_1", online: false }], [{ id: "dev_1", online: true }]])
    await f.store.load()
    expect(f.store.state().connection.kind).toBe("no-device-enrolled")

    await f.elapse()
    await f.elapse()

    expect(f.connected).toEqual(["dev_1"])
    expect(f.store.state().connection.kind).not.toBe("no-device-enrolled")
    expect(f.store.state().connection.kind).not.toBe("no-device-selected")
    f.store.dispose()
  })

  test("stops reading once a machine is chosen or the store is disposed", async () => {
    const chosen = harness([[{ id: "dev_1", online: true }]])
    await chosen.store.load()
    await chosen.elapse()
    expect(chosen.reads()).toBe(1)
    chosen.store.dispose()

    const waiting = harness([[]])
    await waiting.store.load()
    waiting.store.dispose()
    await waiting.elapse()
    expect(waiting.reads()).toBe(1)
  })

  test("leaves the choice to the person when several machines are online", async () => {
    const f = harness([[{ id: "dev_1", online: true }, { id: "dev_2", online: true }]])
    await f.store.load()
    await f.elapse()
    expect(f.reads()).toBe(1)
    expect(f.store.state().connection.kind).toBe("no-device-selected")
    f.store.dispose()
  })
})
