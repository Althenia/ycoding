import { describe, expect, test } from "bun:test"
import { createRemoteHttp } from "../src/remote/http"
import { createRemoteStore } from "../src/remote/store"
import { createRemoteTransport } from "../src/remote/transport"
import { startRelayDouble, waitFor } from "./relay-double"
import { noResend } from "./transport-fence"

const account = {
  user: { id: "user_1" },
  session: { expiresAt: 4_102_444_800_000 },
  devices: [{ id: "dev_1", name: "Studio Mac", createdAt: 1, status: "active", online: true }],
}

describe("remote connection truth", () => {
  test("stays connecting on relay open and relay-answered notices until an agent request succeeds", async () => {
    let releaseWorkspace!: () => void
    const workspaceBlocked = new Promise<void>((resolve) => {
      releaseWorkspace = resolve
    })
    let workspaceArrived = false
    let noticeAnswered = false
    const transitions: string[] = []
    const relay = await startRelayDouble({
      me: account,
      devices: account.devices,
      noticePage: { notices: [], total: 0, unavailable: false },
      noticeHandler: () => {
        noticeAnswered = true
        return { notices: [], total: 0, unavailable: false }
      },
      handler: async (request) => {
        if (request.operation === "workspace.list") {
          workspaceArrived = true
          await workspaceBlocked
          return { ok: true, value: { data: [] } }
        }
        return "default"
      },
    })
    const store = createRemoteStore({
      http: createRemoteHttp({ baseURL: relay.httpURL }),
      createTransport: (deviceID, handlers) =>
        createRemoteTransport({ ...noResend, url: relay.wsURL(deviceID), handlers, resetDelayMs: 10, maxDelayMs: 20 }),
      now: () => 1_000,
    })
    const stop = store.subscribe(() => {
      const kind = store.state().connection.kind
      if (transitions.at(-1) !== kind) transitions.push(kind)
    })
    try {
      await store.load()
      await waitFor(() => store.state().transport.kind === "open" && noticeAnswered && workspaceArrived)
      expect(store.state().connection.kind).toBe("connecting")
      expect(transitions).not.toContain("connected")

      releaseWorkspace()
      await waitFor(() => store.state().connection.kind === "connected")
      expect(store.state().connection).toEqual({ kind: "connected", deviceName: "dev_1" })
      expect(transitions.filter((kind) => kind === "connected")).toEqual(["connected"])
    } finally {
      stop()
      store.dispose()
      await relay.stop()
    }
  })

  test("never flashes connected when the relay reports agent_unavailable on initial connect", async () => {
    const transitions: string[] = []
    const relay = await startRelayDouble({
      me: account,
      devices: account.devices,
      noticePage: { notices: [], total: 0, unavailable: false },
      handler: (request) => {
        if (request.operation === "workspace.list")
          return { ok: false, code: "agent_unavailable", message: "The machine is offline." }
        return "default"
      },
    })
    const store = createRemoteStore({
      http: createRemoteHttp({ baseURL: relay.httpURL }),
      createTransport: (deviceID, handlers) =>
        createRemoteTransport({ ...noResend, url: relay.wsURL(deviceID), handlers, resetDelayMs: 10, maxDelayMs: 20 }),
      now: () => 1_000,
    })
    const stop = store.subscribe(() => {
      const kind = store.state().connection.kind
      if (transitions.at(-1) !== kind) transitions.push(kind)
    })
    try {
      await store.load()
      await waitFor(() => store.state().connection.kind === "offline")
      expect(transitions).not.toContain("connected")
    } finally {
      stop()
      store.dispose()
      await relay.stop()
    }
  })
})
