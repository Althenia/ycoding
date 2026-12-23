import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { RemoteProvider } from "../context"
import { createRemoteHttp } from "../http"
import { createRemoteStore, type RemoteStoreState } from "../store"
import { createAtelierView } from "./atelier-view"
import { createReadingRoom } from "./reading-room"
import { QuickActivity, QuickDock, QuickSettings, QuickSessions, macAccessStatusLabel } from "./quick-dock"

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
      { id: "ses_removed", title: "Removed work", updatedAt: 12, archived: true, removed: true, removedAt: 12 },
      { id: "ses_child", title: "Child task", updatedAt: 10, archived: false, parentID: "ses_root" },
    ],
  })
  expect(html).toContain("Visible root work")
  expect(html).not.toContain("Archived work")
  expect(html).not.toContain("Removed work")
  expect(html).not.toContain("Child task")

  const restoredHtml = renderQuickSessions({
    sessions: [
      { id: "ses_removed", title: "Restored by another client", updatedAt: 25, archived: false, removed: false },
    ],
  })
  expect(restoredHtml).toContain("Restored by another client")
})

test("QuickSessions reconciles external restore without a permanent local removed filter", async () => {
  const source = await Bun.file(new URL("./quick-dock.tsx", import.meta.url)).text()
  expect(source).toContain("pendingRemoved")
  expect(source).toContain("undoTarget")
  expect(source).not.toContain("const [removed, setRemoved]")
})

test("Sessions keeps stale rows visible but disables opening them and offers a retry on inventory failure", () => {
  const html = renderQuickSessions({
    sessions: [{ id: "ses_root", title: "Previous root", updatedAt: 20, archived: false }],
    sessionRowsStale: true,
    sessionListStatus: "error",
    sessionListNotice: "The device timed out.",
  })
  expect(html).toContain("The device timed out.")
  expect(html).toContain("Retry")
  const row = html.split('class="quick-dock__session"')[1]!.split("</button>")[0]!
  expect(row).toContain("Previous root")
  expect(row).toContain("disabled")
  const ready = renderQuickSessions({ sessionListStatus: "ready", sessions: [] })
  expect(ready).toContain("No sessions yet.")
  expect(ready).not.toContain("Retry")
})

test("macAccessStatusLabel reflects actual capability state without inventing granted or preview text", () => {
  expect(macAccessStatusLabel(undefined, {})).toBe("Mac setup · Status not checked")
  expect(macAccessStatusLabel("Studio Mac", {})).toBe("Studio Mac · Status not checked")
  expect(macAccessStatusLabel("Studio Mac", { accessibility: "granted", screenRecording: "granted" })).toBe(
    "Studio Mac · Available",
  )
  expect(macAccessStatusLabel("Studio Mac", { accessibility: "missing", screenRecording: "granted" })).toBe(
    "Studio Mac · 1 missing permission",
  )
  expect(macAccessStatusLabel("Studio Mac", { accessibility: "missing", screenRecording: "missing" })).toBe(
    "Studio Mac · 2 missing permissions",
  )
  expect(macAccessStatusLabel("Studio Mac", { accessibility: "unsupported" })).toBe("Studio Mac · Unsupported")
})

test("QuickSettings preserves existing controls and exposes scope, preferences, privacy, and honest Mac access links", () => {
  const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
  const store = createRemoteStore({
    http: createRemoteHttp(),
    createTransport: () => { throw new Error("Rendering must not connect") },
  })
  const html = renderToString(() => (
    <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>
    <QuickSettings
      scopeLabel="Release planning"
      goalLabel="Off"
      agentLabel="Default agent"
      reasoningLabel="High"
      macMachine="Studio Mac"
      macCapabilities={{ accessibility: "missing", screenRecording: "granted" }}
      onOpenAgent={() => {}}
      jump={() => {}}
    />
    </RemoteProvider>
  ))
  store.dispose()
  if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
  else Reflect.deleteProperty(globalThis, "window")
  expect(html).toContain("All settings")
  expect(html).toContain("Release planning")
  expect(html.match(/role="switch"/g)).toHaveLength(2)
  expect(html).toContain('aria-label="Autonomy"')
  expect(html).toContain('aria-label="Sandbox"')
  expect(html).not.toContain("Session controls")
  expect(html.indexOf("Workspace defaults")).toBeLessThan(html.indexOf('aria-label="Autonomy"'))
  expect(html).toContain("Goal · Off")
  expect(html).toContain("Default agent")
  expect(html).toContain("Reasoning · High")
  expect(html).toContain("Workspace defaults")
  expect(html).toContain("Voice &amp; audio")
  expect(html).toContain("Live Control")
  expect(html).toContain("Privacy &amp; permissions")
  expect(html).toContain("Studio Mac · 1 missing permission")
  expect(html).not.toContain("Prepare the Mac beta")
})

function renderRunningDock(patch: Partial<RemoteStoreState> = {}): string {
  const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
  const store = createRemoteStore({
    http: createRemoteHttp(),
    createTransport: () => {
      throw new Error("Rendering must not connect")
    },
  })
  try {
    store.container.setState((current) => ({
      ...current,
      activeDeviceID: "dev_mac",
      activeSessionID: "ses_root",
      ...patch,
    }))
    return renderToString(() => (
      <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>
        <QuickDock screen={13} choose={() => {}}>
          <QuickActivity
            runningOnly={true}
            reader={createReadingRoom(createAtelierView(() => false, null), () => true, () => false)}
            projects={[{ id: "cgrp_release", name: "Release", roots: ["ses_root"] }]}
            machines={[{ id: "dev_mac", name: "Studio Mac" }]}
            jump={() => {}}
            inspect={() => {}}
            openOwner={() => {}}
          />
        </QuickDock>
      </RemoteProvider>
    ))
  } finally {
    store.dispose()
    if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
    else Reflect.deleteProperty(globalThis, "window")
  }
}

test("Screen 13 QuickDock exposes data-ops-view=running, filters to active tasks, and aligns Project labels", () => {
  const activeHtml = renderRunningDock({
    team: {
      rootID: "ses_root",
      status: "ready",
      pageLoading: false,
      tasks: [
        {
          sessionID: "ses_child_run",
          parentID: "ses_root",
          agent: "worker",
          description: "Verify running dock",
          state: "running",
          revision: 1,
          startedAt: 100,
          updatedAt: 200,
          machineID: "dev_mac",
          projectID: "global",
        },
        {
          sessionID: "ses_child_done",
          parentID: "ses_root",
          agent: "worker",
          description: "Completed history",
          state: "completed",
          revision: 2,
          startedAt: 50,
          updatedAt: 90,
          machineID: "dev_mac",
          projectID: "global",
        },
      ],
      shells: [
        {
          id: "sh_live",
          ownerID: "ses_root",
          command: "printf 'live'",
          status: "running",
          startedAt: 150,
          machineID: "dev_mac",
          machineName: "Studio Mac",
          projectID: "global",
        },
        {
          id: "sh_done",
          ownerID: "ses_root",
          command: "printf 'stopped'",
          status: "exited",
          startedAt: 50,
          completedAt: 80,
          exit: 0,
          machineID: "dev_mac",
          machineName: "Studio Mac",
          projectID: "global",
        },
      ],
      shellStatus: "ready",
      sideChats: [],
      sideChatStatus: "ready",
      sideChatLoading: false,
    },
  })
  expect(activeHtml).toContain('data-screen="13"')
  expect(activeHtml).toContain('data-ops-view="running"')
  expect(activeHtml).toContain('aria-label="Running"')
  expect(activeHtml).toContain('data-task-id="ses_child_run"')
  expect(activeHtml).not.toContain('data-task-id="ses_child_done"')
  expect(activeHtml).toContain('data-shell-id="sh_live"')
  expect(activeHtml).not.toContain('data-shell-id="sh_done"')
  expect(activeHtml).toContain("Release / Studio Mac / Main session")
  expect(activeHtml).not.toContain("global / Studio Mac")

  const idleHtml = renderRunningDock({
    team: {
      rootID: "ses_root",
      status: "ready",
      pageLoading: false,
      tasks: [],
      shells: [
        {
          id: "sh_done",
          ownerID: "ses_root",
          command: "printf 'stopped'",
          status: "exited",
          startedAt: 50,
          completedAt: 80,
          exit: 0,
        },
      ],
      shellStatus: "ready",
      sideChats: [],
      sideChatStatus: "ready",
      sideChatLoading: false,
    },
  })
  expect(idleHtml).toContain("No running tasks.")
  expect(idleHtml).not.toContain('data-shell-id="sh_done"')

  const activityDock = renderToString(() => (
    <QuickDock screen={5} choose={() => {}}>
      <span />
    </QuickDock>
  ))
  expect(activityDock).toContain('data-screen="5"')
  expect(activityDock).not.toContain("data-ops-view")
})

test("QuickDock renders Flip control beside Close with accessible side feedback only when flip is provided", () => {
  const withRight = renderToString(() => (
    <QuickDock screen={4} side="right" close={() => {}} flip={() => {}} choose={() => {}}>
      <span />
    </QuickDock>
  ))
  expect(withRight).toContain('data-dock-side="right"')
  expect(withRight).toContain('class="quick-dock__tools"')
  expect(withRight).toContain('aria-label="Move panel to left side"')
  expect(withRight).toContain('role="status"')
  expect(withRight).toContain("Panel side set to right")
  expect(withRight.indexOf('aria-label="Move panel to left side"')).toBeLessThan(
    withRight.indexOf('aria-label="Close Sessions"'),
  )

  const withLeft = renderToString(() => (
    <QuickDock screen={4} side="left" close={() => {}} flip={() => {}} choose={() => {}}>
      <span />
    </QuickDock>
  ))
  expect(withLeft).toContain('data-dock-side="left"')
  expect(withLeft).toContain('aria-label="Move panel to right side"')
  expect(withLeft).toContain("Panel side set to left")

  const withoutFlip = renderToString(() => (
    <QuickDock screen={4} close={() => {}} choose={() => {}}>
      <span />
    </QuickDock>
  ))
  expect(withoutFlip).not.toContain("Move panel to")
  expect(withoutFlip).not.toContain("Panel side set to")
  expect(withoutFlip).toContain('aria-label="Close Sessions"')
})
