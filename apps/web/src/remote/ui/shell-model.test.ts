import { describe, expect, test } from "bun:test"
import type { SessionView } from "../projection"
import type { SessionInfoView } from "../store"
import {
  settingsCloseTarget,
  settingsSessionReturn,
  activeWorkspaceTool,
  applyCompanionClose,
  companionEdgeForDisplay,
  crossWorkspaceSessionStatus,
  filterSessionLibraryRows,
  groupRailSessions,
  isCompanionExplicitlyClosed,
  isMeetingOpenOnDevice,
  missingCapabilityKeys,
  readCapabilityMap,
  recordCompanionExplicitClose,
  resolveSettingsCatalogTarget,
  routePanelExitMs,
  reconcilePresence,
  remoteActivityDestinations,
  screenRouteHash,
  sessionChips,
  sessionFilterCounts,
  sessionRowSignal,
  settlePresence,
  companionLayoutChange,
  shouldAutoOpenCompanion,
  shouldClearOverlayOnDeviceChange,
  transcriptContextMessages,
  visibleCarouselSessions,
} from "./shell-model"

test("closing restored Settings only reopens the original owner's Session on the same machine", () => {
  const origin = { owner: "owner-1", session_id: "ses_1", device_id: "dev_2", notice_id: "ntc_3" }
  expect(settingsSessionReturn(origin, "owner-1", "dev_2")).toEqual({ session_id: "ses_1", device_id: "dev_2" })
  expect(settingsSessionReturn(origin, "owner-2", "dev_2")).toBeUndefined()
  expect(settingsSessionReturn(origin, "owner-1", "dev_3")).toBeUndefined()
  expect(settingsSessionReturn({ ...origin, session_id: "bad!" }, "owner-1", "dev_2")).toBeUndefined()
  expect(settingsSessionReturn(undefined, "owner-1", "dev_2")).toBeUndefined()
})

test("closing Settings restores the origin screen review hash only when review remains active on the same owner and device", () => {
  const origin = { to: "/remote/sessions" as const, search: { device_id: "dev_1" }, owner: "owner-1", device: "dev_1", reviewScreen: 71 }
  expect(settingsCloseTarget(origin, { owner: "owner-1", device: "dev_1", reviewAt: 49 })).toEqual({
    to: "/remote/sessions",
    search: { device_id: "dev_1" },
    hash: "screen/71",
    reviewScreen: 71,
  })
  expect(settingsCloseTarget(origin, { owner: "owner-1", device: "dev_1", reviewAt: undefined })).toEqual({
    to: "/remote/sessions",
    search: { device_id: "dev_1" },
  })
  expect(settingsCloseTarget({ ...origin, reviewScreen: undefined }, { owner: "owner-1", device: "dev_1", reviewAt: 49 })).toEqual({
    to: "/remote/sessions",
    search: { device_id: "dev_1" },
  })
  expect(settingsCloseTarget(origin, { owner: "owner-2", device: "dev_1", reviewAt: 49 })).toBeUndefined()
  expect(settingsCloseTarget(origin, { owner: "owner-1", device: "dev_2", reviewAt: 49 })).toBeUndefined()
})

const session = (patch: Partial<SessionInfoView> = {}): SessionInfoView => ({
  id: "ses_a",
  title: "Stream remote output safely",
  updatedAt: 1_700_000_000_000,
  archived: false,
  ...patch,
})

const view = (patch: Partial<SessionView> = {}): SessionView => ({
  id: "ses_a",
  status: "idle",
  messages: [],
  requests: [],
  unhandledEvents: 0,
  ...patch,
})

describe("rail Session row signal", () => {
  test("marks a busy Session as running with a text alternative", () => {
    expect(sessionRowSignal(session({ running: true }), undefined)).toEqual({ kind: "running", label: "Running" })
  })

  test("prefers waiting over running when a human is needed", () => {
    expect(sessionRowSignal(session({ running: true, attention: true }), undefined)).toEqual({ kind: "waiting", label: "Waiting for you" })
    expect(sessionRowSignal(session(), view({ requests: [{ kind: "permission", id: "per_1", action: "shell", resources: ["bun test"], askedAt: 0 }] }))).toEqual({ kind: "waiting", label: "Waiting for approval" })
  })

  test("marks a failure-only Session as failed and an idle Session with no status", () => {
    expect(sessionRowSignal(session({ failed: true }), undefined)).toEqual({ kind: "failed", label: "Failed" })
    expect(sessionRowSignal(session(), undefined)).toEqual({ kind: "idle" })
  })
})

describe("rail Session filters and workspace groups", () => {
  const waiting = session({ id: "ses_wait", attention: true, running: true })
  const running = session({ id: "ses_run", running: true })
  const idle = session({ id: "ses_idle" })
  const failed = session({ id: "ses_failed", failed: true })

  test("counts every status when all Sessions are loaded, counting a waiting runner only as waiting", () => {
    expect(sessionFilterCounts([waiting, running, idle, failed], undefined, "all")).toEqual({ all: 4, waiting: 1, running: 1, idle: 2 })
    expect(sessionFilterCounts([], undefined, "all")).toEqual({ all: 0, waiting: 0, running: 0, idle: 0 })
  })

  test("treats a Session with a pending request in the loaded view as waiting", () => {
    expect(sessionFilterCounts([idle], view({ id: "ses_idle", requests: [{ kind: "permission", id: "per_1", action: "shell", resources: ["bun test"], askedAt: 0 }] }), "all")).toEqual({ all: 1, waiting: 1, running: 0, idle: 0 })
  })

  test("reports only the active filter's count when the device already filtered the list", () => {
    expect(sessionFilterCounts([running, running], undefined, "running")).toEqual({ running: 2 })
    expect(sessionFilterCounts([], undefined, "waiting")).toEqual({ waiting: 0 })
  })

  test("groups by reported Project identity, live state and environment rather than folder labels", () => {
    const groups = groupRailSessions([
      session({ id: "a", directory: "/one/same", running: true, scope: "bound" }),
      session({ id: "b", directory: "/two/same", running: true, scope: "bound" }),
      session({ id: "c", directory: "/one/same", attention: true, scope: "bound" }),
      session({ id: "d", directory: "/one/same", running: true, scope: "standalone" }),
    ], undefined, (id) => id === "a" || id === "c" || id === "d" ? { id: "project-1", name: "Same" } : { id: "project-2", name: "Same" }, "device-1")
    expect(groups.map((group) => group.sessions.map((item) => item.id))).toEqual([["a"], ["b"], ["c"], ["d"]])
    expect(new Set(groups.map((group) => group.key)).size).toBe(4)
    expect(groups.map((group) => [group.label, group.detail, group.path])).toEqual([["Same", "Running · Bound", "/one/same"], ["Same", "Running · Bound", "/two/same"], ["Same", "Waiting · Bound", "/one/same"], ["Same", "Running · Standalone", "/one/same"]])
    const unrecorded = groupRailSessions([session({ id: "e", directory: "/workspace/ycoding/", attention: true, scope: "bound" }), session({ id: "f", scope: "standalone", archived: true })])
    expect(unrecorded.map((group) => [group.label, group.detail, group.path])).toEqual([["ycoding", "Waiting · Bound", "/workspace/ycoding/"], ["No project", "Archived · Standalone", undefined]])
    expect(groupRailSessions([])).toEqual([])
  })
})

describe("transcript context messages", () => {
  test("lists loaded user and assistant turns with a one-line excerpt and skips other entries", () => {
    expect(transcriptContextMessages([
      { kind: "user", id: "msg_u", text: "Fix the\n  header", state: "consumed", created: 1 },
      { kind: "synthetic", id: "msg_dot", description: "Steer title", text: "Inspect Work config", created: 1.5 },
      { kind: "assistant", id: "msg_a", agent: "build", parts: [{ kind: "reasoning", ordinal: 0, text: "hidden" }, { kind: "text", ordinal: 1, text: "Moved both" }, { kind: "text", ordinal: 2, text: "into one row." }], created: 2 },
      { kind: "assistant", id: "msg_b", parts: [], created: 3 },
      { kind: "system", id: "msg_s", text: "Notice", created: 4 },
    ])).toEqual([
      { id: "msg_u", role: "User", summary: "Fix the header" },
      { id: "msg_dot", role: "Dot steer", summary: "Inspect Work config" },
      { id: "msg_a", role: "build", summary: "Moved both into one row." },
      { id: "msg_b", role: "Assistant", summary: "No text" },
    ])
  })

  test("shortens a long excerpt to 96 characters ending in an ellipsis", () => {
    const [entry] = transcriptContextMessages([{ kind: "user", id: "msg_long", text: "x".repeat(120), state: "consumed", created: 1 }])
    expect(entry?.summary).toBe(`${"x".repeat(95)}…`)
    expect(entry?.summary.length).toBe(96)
  })
})

describe("request card presence", () => {
  const item = (id: string, text = id) => ({ id, text })
  const ids = (entries: readonly { readonly item: { readonly id: string }; readonly open: boolean }[]) => entries.map((entry) => `${entry.item.id}:${entry.open ? "open" : "closing"}`)

  test("keeps a resolved card closing in its place until its exit settles", () => {
    const shown = reconcilePresence([], [item("a"), item("b")], (entry) => entry.id)
    const resolved = reconcilePresence(shown, [item("a")], (entry) => entry.id)
    expect(ids(resolved)).toEqual(["a:open", "b:closing"])
    expect(ids(settlePresence(resolved, "b"))).toEqual(["a:open"])
  })

  test("reopens a closing card that returns and adds new cards open", () => {
    const closing = reconcilePresence(reconcilePresence([], [item("a"), item("b")], (entry) => entry.id), [item("a")], (entry) => entry.id)
    expect(ids(reconcilePresence(closing, [item("a"), item("b")], (entry) => entry.id))).toEqual(["a:open", "b:open"])
    expect(ids(reconcilePresence(closing, [item("a"), item("c")], (entry) => entry.id))).toEqual(["a:open", "b:closing", "c:open"])
  })

  test("never settles an open card and carries the latest payload while open", () => {
    const shown = reconcilePresence([], [item("a", "first")], (entry) => entry.id)
    expect(ids(settlePresence(shown, "a"))).toEqual(["a:open"])
    expect(reconcilePresence(shown, [item("a", "second")], (entry) => entry.id)[0]?.item.text).toBe("second")
  })
})

describe("remote activity bar destinations", () => {
  test("labels Chat, Sessions, Projects, Workspaces, Usage and an end-pinned Settings, marking only the current one", () => {
    const items = remoteActivityDestinations({ view: "/remote/usage", requests: 0, waiting: 0 })
    expect(items.map((item) => [item.label, item.route, item.current, item.placement ?? "start"])).toEqual([
      ["Chat", "/remote", false, "start"],
      ["Sessions", "/remote/sessions", false, "start"],
      ["Projects", "/remote/projects", false, "start"],
      ["Workspaces", "/remote/workspaces", false, "start"],
      ["Usage", "/remote/usage", true, "start"],
      ["Settings", "/remote/settings", false, "end"],
    ])
    expect(items.every((item) => item.badge === undefined && item.ariaLabel === item.label)).toBe(true)
  })

  test("routes Chat to the selected Session and keeps it current on the landing and the conversation", () => {
    expect(remoteActivityDestinations({ view: "/remote/session", sessionID: "ses_a", requests: 0, waiting: 0 })[0]).toMatchObject({ route: "/remote/session", current: true })
    expect(remoteActivityDestinations({ view: "/remote", requests: 0, waiting: 0 })[0]).toMatchObject({ route: "/remote", current: true })
    expect(remoteActivityDestinations({ view: "/remote/sessions", sessionID: "ses_a", requests: 0, waiting: 0 }).filter((item) => item.current).map((item) => item.id)).toEqual(["sessions"])
  })

  test("counts pending requests on Chat and waiting Sessions on Sessions with spoken names", () => {
    const items = remoteActivityDestinations({ view: "/remote/session", sessionID: "ses_a", requests: 2, waiting: 0 })
    expect(items[0]).toMatchObject({ ariaLabel: "Chat, waiting for your decision", badge: { count: 2, tone: "warning", label: "2 requests waiting" } })
    expect(items[1]).toMatchObject({ ariaLabel: "Sessions, waiting for your decision", badge: { count: 1, label: "1 Session waiting" } })
    expect(remoteActivityDestinations({ view: "/remote", requests: 0, waiting: 3 })[1]?.badge).toEqual({ count: 3, tone: "warning", label: "3 Sessions waiting" })
  })
})

describe("Dots origin badge in session chips and pickers", () => {
  test("includes a neutral Dots origin chip only for dots-executor Sessions", () => {
    expect(sessionChips(session({ origin: "dots-executor" }), undefined)).toEqual([
      { label: "Dots", tone: "neutral", origin: "dots-executor" },
    ])
    expect(sessionChips(session({ origin: "dots-executor", running: true }), undefined)).toEqual([
      { label: "Running", tone: "success" },
      { label: "Dots", tone: "neutral", origin: "dots-executor" },
    ])
    expect(sessionChips(session({ origin: "dots-executor", attention: true }), undefined)).toEqual([
      { label: "Waiting for you", tone: "attention" },
      { label: "Dots", tone: "neutral", origin: "dots-executor" },
    ])
    expect(sessionChips(session({ origin: "dots-unattributed" }), undefined)).toEqual([])
    expect(sessionChips(session(), undefined)).toEqual([])
    expect(sessionChips(session({ running: true }), undefined)).toEqual([{ label: "Running", tone: "success" }])
  })

  test("rail, table, and carousel pickers render data-origin=\"dots-executor\" without adding Running or Failed chips to the rail", async () => {
    const shell = await Bun.file(new URL("./shell.tsx", import.meta.url)).text()
    const row = shell.slice(shell.indexOf("function SessionRow("), shell.indexOf("function SessionSummaryRow("))
    const summary = shell.slice(shell.indexOf("function SessionSummaryRow("), shell.indexOf("function DeviceEmptyState("))
    const carousel = await Bun.file(new URL("./running-sessions.tsx", import.meta.url)).text()
    expect(row).toContain('data-origin={')
    expect(row).toContain("dots-executor")
    expect(row).not.toContain('"Running"')
    expect(row).not.toContain('"Failed"')
    expect(summary).toContain('data-origin={')
    expect(carousel).toContain('data-origin={')
  })
})

describe("route panel exit delay", () => {
  test("waits 140ms only when the system allows motion and the app animations are not off", () => {
    expect(routePanelExitMs({ motion: "on" })).toBe(140)
    expect(routePanelExitMs({ motion: "on", animations: "on" })).toBe(140)
    expect(routePanelExitMs({ motion: "on", animations: "off" })).toBe(0)
    expect(routePanelExitMs({ animations: "on" })).toBe(0)
    expect(routePanelExitMs({})).toBe(0)
  })
})

describe("composer workspace tool and meeting calibration", () => {
  const closed = {
    teamOpen: false,
    companionTab: "activity" as const,
    readerSessionsOpen: false,
    readerChangesOpen: false,
    readerTimeline: false,
  }

  test("maps open route and session panel state to 1-based screen IDs", () => {
    expect(activeWorkspaceTool({ view: "/remote/settings", ...closed })).toBe(6)
    expect(activeWorkspaceTool({ view: "/remote/usage", ...closed })).toBe(16)
    expect(activeWorkspaceTool({ view: "/remote/projects", ...closed })).toBe(7)
    expect(activeWorkspaceTool({ view: "/remote/sessions", ...closed })).toBe(4)
    expect(activeWorkspaceTool({ view: "/remote/session", ...closed, teamOpen: true, companionTab: "activity" })).toBe(5)
    expect(activeWorkspaceTool({ view: "/remote/session", ...closed, teamOpen: true, companionTab: "running" })).toBe(13)
    expect(activeWorkspaceTool({ view: "/remote/session", ...closed, teamOpen: true, companionTab: "changes" })).toBe(21)
    expect(activeWorkspaceTool({ view: "/remote/session", ...closed, teamOpen: true, companionTab: "context" })).toBe(14)
    expect(activeWorkspaceTool({ view: "/remote/session", ...closed, readerChangesOpen: true, readerTimeline: false })).toBe(21)
    expect(activeWorkspaceTool({ view: "/remote/session", ...closed, readerChangesOpen: true, readerTimeline: true })).toBeUndefined()
    expect(activeWorkspaceTool({ view: "/remote/session", ...closed, readerSessionsOpen: true })).toBe(4)
    expect(activeWorkspaceTool({ view: "/remote/session", ...closed })).toBeUndefined()
    expect(activeWorkspaceTool({ view: "/remote", ...closed })).toBeUndefined()
    expect(activeWorkspaceTool({ view: "/remote/workspaces", ...closed })).toBeUndefined()
  })

  test("marks meeting active only for non-terminal meetings on the active device", () => {
    expect(isMeetingOpenOnDevice({ activeDeviceID: "dev_1", roomDeviceID: "dev_1", phase: "listening" })).toBe(true)
    expect(isMeetingOpenOnDevice({ activeDeviceID: "dev_1", roomDeviceID: "dev_1", phase: "ready" })).toBe(true)
    expect(isMeetingOpenOnDevice({ activeDeviceID: "dev_1", roomDeviceID: "dev_1", phase: "joining" })).toBe(true)
    expect(isMeetingOpenOnDevice({ activeDeviceID: "dev_1", roomDeviceID: "dev_1", phase: "waiting" })).toBe(true)
    expect(isMeetingOpenOnDevice({ activeDeviceID: "dev_1", roomDeviceID: "dev_1", phase: "reconnecting" })).toBe(true)
    expect(isMeetingOpenOnDevice({ activeDeviceID: "dev_1", roomDeviceID: "dev_1", phase: "leaving" })).toBe(true)
    expect(isMeetingOpenOnDevice({ activeDeviceID: "dev_1", roomDeviceID: "dev_2", phase: "listening" })).toBe(false)
    expect(isMeetingOpenOnDevice({ activeDeviceID: undefined, roomDeviceID: "dev_1", phase: "listening" })).toBe(false)
    expect(isMeetingOpenOnDevice({ activeDeviceID: "dev_1", roomDeviceID: "dev_1", phase: "left" })).toBe(false)
    expect(isMeetingOpenOnDevice({ activeDeviceID: "dev_1", roomDeviceID: "dev_1", phase: "denied" })).toBe(false)
    expect(isMeetingOpenOnDevice({ activeDeviceID: "dev_1", roomDeviceID: "dev_1", phase: "failed" })).toBe(false)
    expect(isMeetingOpenOnDevice({ activeDeviceID: "dev_1", roomDeviceID: "dev_1", phase: "unknown" })).toBe(false)
    expect(isMeetingOpenOnDevice({ activeDeviceID: "dev_1", roomDeviceID: undefined, phase: undefined })).toBe(false)
  })
})

describe("workspace display companion bindings", () => {
  const ready = {
    alreadyApplied: false,
    startup: true,
    sessionShown: true,
    hasTeam: true,
    officeShown: false,
    phoneLayout: false,
    viewportWidth: 780,
  }

  test("auto-opens companion at launch only when startup is enabled and layout can dock", () => {
    expect(shouldAutoOpenCompanion(ready)).toBe(true)
    expect(shouldAutoOpenCompanion({ ...ready, viewportWidth: 1440 })).toBe(true)
    expect(shouldAutoOpenCompanion({ ...ready, viewportWidth: 779 })).toBe(false)
    expect(shouldAutoOpenCompanion({ ...ready, phoneLayout: true })).toBe(false)
    expect(shouldAutoOpenCompanion({ ...ready, startup: false })).toBe(false)
    expect(shouldAutoOpenCompanion({ ...ready, alreadyApplied: true })).toBe(false)
    expect(shouldAutoOpenCompanion({ ...ready, explicitlyClosed: true })).toBe(false)
    expect(shouldAutoOpenCompanion({ ...ready, explicitlyClosed: false })).toBe(true)
    expect(shouldAutoOpenCompanion({ ...ready, officeShown: true })).toBe(false)
    expect(shouldAutoOpenCompanion({ ...ready, hasTeam: false })).toBe(false)
    expect(shouldAutoOpenCompanion({ ...ready, sessionShown: false })).toBe(false)
  })

  test("persists explicit companion closure only for the same owner, machine, and Session and clears on reopen", () => {
    const store = new Map<string, string>()
    const storage = {
      getItem: (key: string) => store.get(key) ?? null,
      setItem: (key: string, value: string) => { store.set(key, value) },
    }
    const target = { ownerID: "owner_1", deviceID: "dev_1", sessionID: "ses_1" }
    expect(isCompanionExplicitlyClosed(storage, target)).toBe(false)
    expect(recordCompanionExplicitClose(storage, target, true)).toBe(true)
    expect(isCompanionExplicitlyClosed(storage, target)).toBe(true)
    expect(shouldAutoOpenCompanion({ ...ready, explicitlyClosed: isCompanionExplicitlyClosed(storage, target) })).toBe(false)

    expect(isCompanionExplicitlyClosed(storage, { ownerID: "owner_1", deviceID: "dev_1", sessionID: "ses_2" })).toBe(false)
    expect(isCompanionExplicitlyClosed(storage, { ownerID: "owner_1", deviceID: "dev_2", sessionID: "ses_1" })).toBe(false)
    expect(isCompanionExplicitlyClosed(storage, { ownerID: "owner_2", deviceID: "dev_1", sessionID: "ses_1" })).toBe(false)
    expect(isCompanionExplicitlyClosed(storage, { ownerID: "owner_1", deviceID: "dev_1" })).toBe(false)
    expect(recordCompanionExplicitClose(storage, { ownerID: "owner_1", deviceID: "dev_1" }, true)).toBe(false)

    const sibling = { ownerID: "owner_1", deviceID: "dev_1", sessionID: "ses_keep" }
    expect(recordCompanionExplicitClose(storage, sibling, true)).toBe(true)
    expect(recordCompanionExplicitClose(storage, target, false)).toBe(true)
    expect(isCompanionExplicitlyClosed(storage, target)).toBe(false)
    expect(isCompanionExplicitlyClosed(storage, sibling)).toBe(true)

    store.set("ycoding.companion.closed.v1", "{bad-json")
    expect(isCompanionExplicitlyClosed(storage, sibling)).toBe(false)
    expect(isCompanionExplicitlyClosed(undefined, sibling)).toBe(false)
  })

  test("records explicit companion dismiss separately from internal navigation and dock closes", () => {
    const store = new Map<string, string>()
    const storage = {
      getItem: (key: string) => store.get(key) ?? null,
      setItem: (key: string, value: string) => { store.set(key, value) },
    }
    const target = { ownerID: "owner_1", deviceID: "dev_1", sessionID: "ses_1" }

    expect(applyCompanionClose(storage, target, { explicit: false, dockActive: false })).toBe(false)
    expect(isCompanionExplicitlyClosed(storage, target)).toBe(false)
    expect(shouldAutoOpenCompanion({ ...ready, explicitlyClosed: isCompanionExplicitlyClosed(storage, target) })).toBe(true)

    expect(applyCompanionClose(storage, target, { explicit: true, dockActive: true })).toBe(false)
    expect(isCompanionExplicitlyClosed(storage, target)).toBe(false)

    expect(applyCompanionClose(storage, target, { explicit: true, dockActive: false })).toBe(true)
    expect(isCompanionExplicitlyClosed(storage, target)).toBe(true)
    expect(shouldAutoOpenCompanion({ ...ready, explicitlyClosed: isCompanionExplicitlyClosed(storage, target) })).toBe(false)

    expect(recordCompanionExplicitClose(storage, target, false)).toBe(true)
    expect(isCompanionExplicitlyClosed(storage, target)).toBe(false)
    expect(shouldAutoOpenCompanion({ ...ready, explicitlyClosed: isCompanionExplicitlyClosed(storage, target) })).toBe(true)
  })

  test("syncs companion dock side from workspace display without clobbering floating or bottom layouts on load", () => {
    expect(companionEdgeForDisplay({ side: "left", sideChanged: false, mode: "docked", edge: "right" })).toBe("left")
    expect(companionEdgeForDisplay({ side: "right", sideChanged: false, mode: "docked", edge: "left" })).toBe("right")
    expect(companionEdgeForDisplay({ side: "left", sideChanged: false, mode: "docked", edge: "left" })).toBeUndefined()
    expect(companionEdgeForDisplay({ side: "left", sideChanged: false, mode: "floating", edge: "right" })).toBeUndefined()
    expect(companionEdgeForDisplay({ side: "left", sideChanged: false, mode: "docked", edge: "bottom" })).toBeUndefined()
    expect(companionEdgeForDisplay({ side: "left", sideChanged: true, mode: "floating", edge: "right" })).toBe("left")
    expect(companionEdgeForDisplay({ side: "right", sideChanged: true, mode: "docked", edge: "bottom" })).toBe("right")
  })
})

describe("interaction capability report helpers", () => {
  test("reads only reported capability strings and lists strictly missing keys", () => {
    const parsed = readCapabilityMap({
      data: {
        machine: "Mac Studio",
        capabilities: {
          accessibility: "granted",
          screenRecording: "missing",
          helperAttended: "unsupported",
          extensionAttended: 42,
        },
      },
    })
    expect(parsed.machine).toBe("Mac Studio")
    expect(parsed.capabilities).toEqual({
      accessibility: "granted",
      screenRecording: "missing",
      helperAttended: "unsupported",
    })
    expect(missingCapabilityKeys(parsed.capabilities)).toEqual(["screenRecording"])
    expect(readCapabilityMap(undefined)).toEqual({ machine: undefined, capabilities: {} })
    expect(readCapabilityMap({ data: { capabilities: null } })).toEqual({ machine: undefined, capabilities: {} })
    expect(missingCapabilityKeys({ accessibility: "granted", screenRecording: "unknown" })).toEqual([])
  })
})

describe("visibleCarouselSessions", () => {
  test("drops archived carousel rows directly or when marked archived in sessions", () => {
    const carousel = [
      session({ id: "ses_keep", archived: false }),
      session({ id: "ses_direct", archived: true }),
      session({ id: "ses_stale", archived: false }),
    ]
    const sessions = [session({ id: "ses_stale", archived: true })]
    expect(visibleCarouselSessions(carousel, sessions).map((row) => row.id)).toEqual(["ses_keep"])
    expect(visibleCarouselSessions(undefined, sessions)).toEqual([])
  })
})

describe("screenRouteHash", () => {
  test("preserves screen/<n> hash for review-index cross-route navigation and omits hash for normal workspace jumps", () => {
    expect(screenRouteHash(7, true)).toBe("screen/7")
    expect(screenRouteHash(54, true)).toBe("screen/54")
    expect(screenRouteHash(82, true)).toBe("screen/82")
    expect(screenRouteHash(7, false)).toBeUndefined()
    expect(screenRouteHash(54, false)).toBeUndefined()
    expect(screenRouteHash(0, true)).toBeUndefined()
    expect(screenRouteHash(136, true)).toBeUndefined()
    expect(screenRouteHash(7.5, true)).toBeUndefined()
  })
})

describe("resolveSettingsCatalogTarget", () => {
  const groups = [{ id: "ws_current" }, { id: "ws_other" }]

  test("prefers activeSessionID and falls back to same-owner same-device restored session", () => {
    expect(
      resolveSettingsCatalogTarget({
        activeDeviceID: "dev_1",
        ownerID: "owner_1",
        activeSessionID: "ses_active",
        settingsSession: { owner: "owner_1", session_id: "ses_saved", device_id: "dev_1" },
        newSessionWorkspace: { deviceID: "dev_1", workspaceID: "ws_current" },
        selectedWorkspaceID: "ws_other",
        sessionGroups: groups,
      }),
    ).toEqual({ sessionID: "ses_active" })

    expect(
      resolveSettingsCatalogTarget({
        activeDeviceID: "dev_1",
        ownerID: "owner_1",
        settingsSession: { owner: "owner_1", session_id: "ses_saved", device_id: "dev_1" },
        selectedWorkspaceID: "ws_current",
        sessionGroups: groups,
      }),
    ).toEqual({ sessionID: "ses_saved" })
  })

  test("resolves current-device workspace on direct settings navigation and rejects stale wrong-device or wrong-owner scope", () => {
    expect(
      resolveSettingsCatalogTarget({
        activeDeviceID: "dev_1",
        ownerID: "owner_1",
        selectedWorkspaceID: "ws_current",
        sessionGroups: groups,
      }),
    ).toEqual({ workspaceID: "ws_current" })

    expect(
      resolveSettingsCatalogTarget({
        activeDeviceID: "dev_1",
        ownerID: "owner_1",
        newSessionWorkspace: { deviceID: "dev_1", workspaceID: "ws_brand_new" },
        selectedWorkspaceID: "ws_current",
        sessionGroups: groups,
      }),
    ).toEqual({ workspaceID: "ws_brand_new" })

    expect(
      resolveSettingsCatalogTarget({
        activeDeviceID: "dev_2",
        ownerID: "owner_1",
        settingsSession: { owner: "owner_1", session_id: "ses_dev1", device_id: "dev_1" },
        newSessionWorkspace: { deviceID: "dev_1", workspaceID: "ws_dev1" },
        selectedWorkspaceID: "ws_stale_not_in_groups",
        sessionGroups: groups,
      }),
    ).toBeUndefined()

    expect(
      resolveSettingsCatalogTarget({
        activeDeviceID: "dev_1",
        ownerID: "owner_2",
        settingsSession: { owner: "owner_1", session_id: "ses_owner1", device_id: "dev_1" },
        selectedWorkspaceID: "ws_current",
        sessionGroups: groups,
      }),
    ).toEqual({ workspaceID: "ws_current" })

    expect(
      resolveSettingsCatalogTarget({
        activeDeviceID: undefined,
        ownerID: "owner_1",
        activeSessionID: "ses_orphan",
        selectedWorkspaceID: "ws_current",
        sessionGroups: groups,
      }),
    ).toBeUndefined()
  })
})

describe("filterSessionLibraryRows and crossWorkspaceSessionStatus", () => {
  test("filterSessionLibraryRows keeps Recent, Archived, and Removed strictly disjoint", () => {
    const rows = [
      session({ id: "ses_recent", title: "Recent", updatedAt: 3, archived: false }),
      session({ id: "ses_archived", title: "Archived", updatedAt: 2, archived: true }),
      session({ id: "ses_removed", title: "Removed", updatedAt: 1, archived: true, removed: true, removedAt: 1 }),
    ]
    expect(filterSessionLibraryRows(rows, "recent").map((row) => row.id)).toEqual(["ses_recent"])
    expect(filterSessionLibraryRows(rows, "archived").map((row) => row.id)).toEqual(["ses_archived"])
    expect(filterSessionLibraryRows(rows, "removed").map((row) => row.id)).toEqual(["ses_removed"])
    expect(filterSessionLibraryRows(rows, "all").map((row) => row.id)).toEqual(["ses_recent", "ses_archived", "ses_removed"])
    expect(filterSessionLibraryRows([], "removed")).toEqual([])
  })

  test("crossWorkspaceSessionStatus derives status from actual SessionInfoView.lost, attention, and running data", () => {
    expect(crossWorkspaceSessionStatus(session({ lost: true }), undefined)).toBe("Background result lost")
    expect(crossWorkspaceSessionStatus(session({ lost: true, running: true }), undefined)).toBe("Background result lost")
    expect(crossWorkspaceSessionStatus(session({ lost: true, attention: true }), undefined)).toBe("Background result lost")
    expect(crossWorkspaceSessionStatus(session({ attention: true, running: true }), undefined)).toBe("Waiting for you")
    expect(
      crossWorkspaceSessionStatus(
        session({ lost: true }),
        view({ requests: [{ kind: "permission", id: "per_1", action: "shell", resources: ["bun test"], askedAt: 0 }] }),
      ),
    ).toBe("Waiting for you")
    expect(crossWorkspaceSessionStatus(session({ running: true }), undefined)).toBe("Running")
    expect(crossWorkspaceSessionStatus(session(), undefined)).toBe("Recent")
  })

  test("preserves cold initial deep link while clearing overlays on disconnect and device switch", () => {
    expect(shouldClearOverlayOnDeviceChange(undefined, undefined)).toBe(false)
    expect(shouldClearOverlayOnDeviceChange(undefined, "dev_1")).toBe(false)
    expect(shouldClearOverlayOnDeviceChange("dev_1", "dev_1")).toBe(false)
    expect(shouldClearOverlayOnDeviceChange("dev_1", undefined)).toBe(true)
    expect(shouldClearOverlayOnDeviceChange("dev_1", "dev_2")).toBe(true)

    const transitions: Array<string | undefined> = ["dev_1", undefined, "dev_2"]
    let previous: string | undefined = undefined
    const clearedAt = transitions.map((next) => {
      const clear = shouldClearOverlayOnDeviceChange(previous, next)
      previous = next
      return clear
    })
    expect(clearedAt).toEqual([false, true, false])
  })
})

test("a companion that opened by itself does not cover the chat when the window narrows to a phone", () => {
  const open = { phoneLayout: true, open: true, autoOpened: true, hiddenForPhone: false }
  expect(companionLayoutChange(open)).toBe("hide")
  expect(companionLayoutChange({ ...open, autoOpened: false })).toBeUndefined()
  expect(companionLayoutChange({ phoneLayout: false, open: false, autoOpened: true, hiddenForPhone: true })).toBe("restore")
  expect(companionLayoutChange({ phoneLayout: false, open: false, autoOpened: false, hiddenForPhone: false })).toBeUndefined()
})
