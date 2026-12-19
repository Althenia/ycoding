import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { RemoteProvider } from "../context"
import { createRemoteHttp } from "../http"
import { createRemoteStore, type RemoteStoreState } from "../store"
import { QuickSessions } from "./quick-dock"

function renderQuickSessions(patch: Partial<RemoteStoreState> = {}): string {
  const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
  const store = createRemoteStore({
    http: createRemoteHttp(),
    createTransport: () => { throw new Error("Rendering must not connect") },
  })
  try {
    store.container.setState((current) => ({ ...current, ...patch }))
    return renderToString(() => (
      <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>
        <QuickSessions
          meetings={{ listRecent: async () => [], openRecent: async () => false, recentError: () => "" }}
          connected={true}
          create={() => {}}
          library={() => {}}
          open={() => {}}
          recap={() => {}}
        />
      </RemoteProvider>
    ))
  } finally {
    store.dispose()
    if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
    else Reflect.deleteProperty(globalThis, "window")
  }
}

test("QuickSessions lists only non-archived root Sessions without falling back to carousel data", () => {
  const emptyHtml = renderQuickSessions({
    sessionGroups: [],
    sessions: [],
    sessionQuery: "",
    sessionFilter: "all",
    carouselSessions: [
      { id: "ses_carousel", title: "Carousel only work", workspaceName: "ycoding", updatedAt: 20, archived: false },
    ],
  })
  expect(emptyHtml).not.toContain("Carousel only work")

  const html = renderQuickSessions({
    sessions: [
      { id: "ses_root", title: "Visible root work", updatedAt: 20, archived: false },
      { id: "ses_arch", title: "Archived work", updatedAt: 15, archived: true },
      { id: "ses_child", title: "Child task", updatedAt: 10, archived: false, parentID: "ses_root" },
    ],
  })
  expect(html).toContain("Visible root work")
  expect(html).not.toContain("Archived work")
  expect(html).not.toContain("Child task")
})
