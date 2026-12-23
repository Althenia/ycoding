import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { createRemoteHttp } from "../http"
import { createRemoteStore } from "../store"
import { RemoteProvider } from "../context"
import { SessionIdentity } from "./session-identity"

test("a Session library row can name the workspace and the machine that hold the Session", () => {
  const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "", hash: "" } } })
  const store = createRemoteStore({ http: createRemoteHttp(), createTransport: () => { throw new Error("Rendering must not connect") } })
  try {
    store.container.setState((current) => ({
      ...current,
      activeDeviceID: "dev_1",
      devices: [{ id: "dev_1", name: "Paired Mac", createdAt: 1, status: "active", online: true }],
      sessionGroups: [{ id: "wrk_1", projectID: "prj_1", directory: "/work/review", name: "Screen review" } as (typeof current.sessionGroups)[number]],
    }))
    const html = renderToString(() => (
      <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>
        <SessionIdentity session={{ id: "ses_1", title: "Release notes", workspaceID: "wrk_1", updatedAt: 1, archived: false }} />
      </RemoteProvider>
    ))
    expect(html).toContain("Screen review · Paired Mac")
  } finally {
    store.dispose()
    if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
    else Reflect.deleteProperty(globalThis, "window")
  }
})
