import { render } from "solid-js/web"
import { createRemoteHttp } from "../src/remote/http"
import { RemoteProvider } from "../src/remote/context"
import { createRemoteStore, type RemoteStore, type RemoteStoreState } from "../src/remote/store"
import { quotaCopy } from "../src/remote/alert"
import type { RemoteNotificationView } from "../src/remote/notifications"
import { createNotificationInbox, NotificationCenter, ToastLayer } from "../src/remote/ui/notifications"
import "../src/styles/tokens.css"
import "../src/styles/base.css"

const parameters = new URLSearchParams(location.search)
document.documentElement.dataset.theme = parameters.get("theme") === "dark" ? "dark" : "light"

const baseline = (id: string, category: RemoteNotificationView["category"], at: number, sessionID: string, titled = true, live = false, synced = true): RemoteNotificationView => ({
  id, category, at, sessionID, ...(titled ? { sessionTitle: sessionID === "ses_alpha" ? "Alpha Session" : "Beta Session" } : {}), synced, live,
  title: "YCoding notice", body: "An action needs attention.",
})
const initial = parameters.get("initial") === "empty" ? [] : [
  baseline("notice_initial_2", "approval-requested", Date.now(), "ses_beta"),
  baseline("notice_initial_1", "agent-completed", Date.now() - 120_000, "ses_alpha"),
]
const base = createRemoteStore({ http: createRemoteHttp(), createTransport: () => { throw new Error("Fixture does not connect") } })
const syncState = (notifications: readonly RemoteNotificationView[]): RemoteStoreState["noticeSync"] =>
  ({ status: parameters.get("sync") === "error" ? "error" : "ready", total: notifications.length, loaded: notifications.length, hidden: 0, loadingMore: false,
    message: parameters.get("sync") === "error" ? "Some notifications could not be saved. Stored unread notifications remain available." : undefined })
base.container.setState((state) => ({ ...state, notifications: initial, noticeSync: syncState(initial) }))
let serial = 0
const opened: string[] = []
const openedUsage: string[] = []
const retries: string[] = []
const dismissals: string[] = []
const publish = (notifications: readonly RemoteNotificationView[]) => {
  base.container.setState((state) => ({ ...state, notifications, noticeSync: syncState(notifications) }))
}
const store: RemoteStore = {
  ...base,
  retryMutation: async (id) => { retries.push(id) },
  dismissMutationToast: (id) => { dismissals.push(id); base.dismissMutationToast(id) },
  load: async () => {},
  readNotification: async (id) => { publish(base.state().notifications.filter((entry) => entry.id !== id)) },
  readAllNotifications: async () => { publish([]) },
  loadMoreNotifications: async () => {},
  reloadNotifications: async () => {},
}
Object.assign(window, {
  remoteOutcomeActions: () => ({ retries, dismissals }),
  remoteReviewFailure: (retry: boolean) => {
    const toast = { id: "review_fixture", sessionID: "ses_alpha", label: "Review decision", state: "failed" as const, detail: "Restart recovery cannot be decided in the current task state" }
    base.container.setState((state) => ({
      ...state, mutationToasts: [toast],
      mutations: retry ? [{ ...toast, kind: "review", operation: "session.review.decide", input: {} }] : [],
    }))
  },
  remoteNotify: (category: RemoteNotificationView["category"] = "approval-requested", sessionID = "ses_alpha", titled = true, synced = category !== "approval-requested") => {
    const entry = baseline(`notice_live_${++serial}`, category, Date.now(), sessionID, titled, true, synced)
    publish([entry, ...base.state().notifications].slice(0, 50))
  },
  remoteResolveTitle: (sessionID: string, title: string) => publish(base.state().notifications.map((entry) => entry.sessionID === sessionID ? { ...entry, sessionTitle: title } : entry)),
  remoteNotifyQuota: (milestone: "almost-out" | "cutting-it-close" | "will-run-out" = "almost-out", deviceID = "dev_studio") => {
    const copy = quotaCopy(milestone)
    publish([{ id: `quota_${deviceID}_${++serial}`, category: "quota-pace" as const, at: Date.now(), deviceID, synced: false, live: true, ...copy }, ...base.state().notifications].slice(0, 50))
  },
  remoteWaiting: (ids: readonly string[]) => base.container.setState((state) => ({ ...state, sessionStatus: { running: new Set(), attention: new Set(ids), outstanding: new Set(), failed: new Set(), lost: new Set() } })),
  remoteOpened: () => opened.slice(),
  remoteOpenedUsage: () => openedUsage.slice(),
})
function Fixture() {
  const inbox = createNotificationInbox()
  return <main style={{ "min-height": "100dvh", background: "var(--yc-plane-canvas)", color: "var(--yc-ink)" }}>
    <header data-toast-clearance style={{ display: "flex", "align-items": "center", "justify-content": "space-between", height: "var(--yc-header-h)", padding: "0 var(--yc-gutter)", "border-bottom": "1px solid var(--yc-line-subtle)", background: "var(--yc-plane-recess)" }}>
      <strong>YCoding</strong>
      <NotificationCenter inbox={inbox} onOpenSession={(id) => opened.push(id)} onOpenUsage={(id) => openedUsage.push(id)} />
    </header>
    <p style={{ padding: "var(--yc-space-6) var(--yc-gutter)" }}>Conversation workspace</p>
    <ToastLayer sessionID="ses_alpha" onOpenSession={(id) => opened.push(id)} />
  </main>
}

const root = document.getElementById("app")
if (!root) throw new Error("Missing notifications fixture root")
render(() => <RemoteProvider createStore={() => store}><Fixture /></RemoteProvider>, root)
