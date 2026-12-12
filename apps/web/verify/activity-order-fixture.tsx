import { outputFirst } from "../src/remote/ui/output-first"
import { render } from "solid-js/web"
import { RouterProvider } from "@tanstack/solid-router"
import { createAppRouter } from "../src/app"
import { ThemeProvider } from "../src/theme/theme-store"
import type { RemoteHttp } from "../src/remote/http"
import { createRemoteStore } from "../src/remote/store"
import { createRemoteTransport } from "../src/remote/transport"
import { ATELIER_VIEW_KEY } from "../src/remote/ui/atelier-view"
import "../src/styles/tokens.css"
import "../src/styles/base.css"
import "../src/styles/remote.css"

if (new URLSearchParams(location.search).get("details") !== "folded") outputFirst.setAll(true)

window.localStorage.setItem(ATELIER_VIEW_KEY, "focus")

const relay = new URL(new URLSearchParams(location.search).get("relay") ?? "")
if (relay.protocol !== "ws:" || relay.hostname !== "127.0.0.1") throw new Error("Activity fixture requires a loopback relay")
const devices = [{ id: "dev_1", name: "Activity fixture", createdAt: 1, status: "active" as const, online: true }]
const http: RemoteHttp = {
  me: async () => ({ ok: true, value: { user: { id: "user_fixture" }, session: { expiresAt: Date.now() + 60_000 }, devices } }),
  devices: async () => ({ ok: true, value: devices }),
  createEnrollment: async () => ({ ok: false, status: 503, kind: "http", message: "Fixture only" }),
  revokeDevice: async () => ({ ok: true, value: undefined }),
  setDeviceAlias: async (deviceID, alias) => ({ ok: true, value: { deviceID, alias } }),
  removeRevokedDevices: async () => ({ ok: true, value: undefined }),
  logout: async () => ({ ok: true, value: undefined }),
}
const store = createRemoteStore({ http, createTransport: (_id, handlers, fence) => createRemoteTransport({ ...fence, url: relay.href, handlers }), batchMs: 1 })
Object.assign(window, { activityStore: store })
window.history.replaceState(null, "", "/remote/sessions")
const router = createAppRouter({ createRemoteStore: () => store })
Object.assign(window, { activityOpen: (id: string) => router.navigate({ to: "/remote/session", search: { session_id: id } }) })
render(() => <ThemeProvider><RouterProvider router={router} /></ThemeProvider>, document.getElementById("root")!)
await store.load()
