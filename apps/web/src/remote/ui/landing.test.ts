import { expect, test } from "bun:test"
import { LANDING_SUGGESTIONS, formatElapsed, landingActiveRows, landingEmptyState, landingFocusSummary, landingGreeting, livingCanvasLive, recentSessionCards, relativeTime } from "./landing-model"

const now = Date.UTC(2026, 11, 11, 12, 0, 0)

test("landing has no separate New Meeting button or Meeting starter card", async () => {
  const landing = await Bun.file(new URL("new-session.tsx", import.meta.url)).text()
  expect(landing).not.toMatch(/NewMeeting\b/)
  expect(landing).not.toContain("meeting-new")
  expect(LANDING_SUGGESTIONS.some(item => item.title.includes("Meeting"))).toBe(false)
})
const session = (id: string, init: Partial<Parameters<typeof recentSessionCards>[0][number]> = {}) => ({ id, title: `Session ${id}`, updatedAt: now - 60_000, archived: false, ...init })

test("offers four starter cards with distinct titles, a one-line hint and a distinct kind each", () => {
  expect(LANDING_SUGGESTIONS.length).toBe(4)
  expect(new Set(LANDING_SUGGESTIONS.map((card) => card.title)).size).toBe(4)
  expect(LANDING_SUGGESTIONS.every((card) => card.title.trim() !== "" && card.hint.trim() !== "" && !card.hint.includes("\n"))).toBe(true)
  expect(new Set(LANDING_SUGGESTIONS.map((card) => card.kind)).size).toBe(4)
})

test("the greeting follows the local hour", () => {
  expect([0, 4, 5, 11, 12, 17, 18, 23].map(landingGreeting)).toEqual(["Good evening.", "Good evening.", "Good morning.", "Good morning.", "Good afternoon.", "Good afternoon.", "Good evening.", "Good evening."])
})

test("the living canvas plays only while the landing is visible, active and animated", () => {
  const live = { visible: true, active: true, animations: true, reducedMotion: false }
  expect(livingCanvasLive(live)).toBe(true)
  expect(livingCanvasLive({ ...live, visible: false })).toBe(false)
  expect(livingCanvasLive({ ...live, active: false })).toBe(false)
  expect(livingCanvasLive({ ...live, animations: false })).toBe(false)
  expect(livingCanvasLive({ ...live, reducedMotion: true })).toBe(false)
})

test("relative time reads just now, minutes, hours, days and then a date", () => {
  expect(relativeTime(now - 10_000, now)).toBe("just now")
  expect(relativeTime(now - 5 * 60_000, now)).toBe("5m ago")
  expect(relativeTime(now - 3 * 3_600_000, now)).toBe("3h ago")
  expect(relativeTime(now - 2 * 86_400_000, now)).toBe("2d ago")
  expect(relativeTime(now - 30 * 86_400_000, now)).toBe("Nov 11")
  expect(relativeTime(now + 5_000, now)).toBe("just now")
})

test("recent cards keep root, unarchived Sessions by latest activity, at most four, with reported status only", () => {
  const cards = recentSessionCards([
    session("old", { updatedAt: now - 9 * 86_400_000, running: false }),
    session("child", { parentID: "old" }),
    session("archived", { archived: true }),
    session("run", { running: true, activeAt: now - 1_000, directory: "/work/atelier" }),
    session("wait", { attention: true, running: false, updatedAt: now - 120_000 }),
    session("fail", { failed: true, running: false, updatedAt: now - 180_000 }),
    session("unknown", { updatedAt: now - 240_000 }),
  ], (item) => item.directory === undefined ? "No workspace" : "atelier", now)
  expect(cards.map((card) => card.id)).toEqual(["run", "wait", "fail", "unknown"])
  expect(cards.map((card) => [card.status, card.statusLabel])).toEqual([["running", "Running"], ["waiting", "Waiting"], ["failed", "Failed"], ["unreported", "Status not received"]])
  expect(cards[0]).toMatchObject({ title: "Session run", workspace: "atelier", time: "just now" })
  expect(cards[1]?.workspace).toBe("No workspace")
})

test("an idle Session reported as not running shows Idle", () => {
  expect(recentSessionCards([session("a", { running: false })], () => "repo", now)[0]).toMatchObject({ status: "idle", statusLabel: "Idle" })
})

test("Atelier gap: landing titles use the app heading role and the open shelf keeps keyboard focus visible", async () => {
  const css = await Bun.file(new URL("landing.css", import.meta.url)).text()
  expect(css).toMatch(/\.landing-starter__title \{[^}]*var\(--yc-font-serif\)/)
  expect(css).toMatch(/\.landing \.landing-card__title \{[^}]*var\(--yc-font-serif\)/)
  expect(css).toMatch(/\.landing \.landing-card:focus-visible \{[^}]*var\(--yc-focus-glow\)/)
  expect(css.match(/\.landing-recent__empty \{[^}]*\}/)?.[0]).not.toMatch(/border|background/)
})

test("empty landing distinguishes Board and Timeline without duplicating tabpanel ownership", async () => {
  expect(landingEmptyState("focus")).toBeUndefined()
  expect(landingEmptyState("board")?.lanes).toEqual(["Conversation", "Working result", "Saved"])
  expect(landingEmptyState("timeline")?.heading).toBe("Timeline")
  expect(landingEmptyState("timeline")?.lanes).toEqual([])
  const source = await Bun.file(new URL("new-session.tsx", import.meta.url)).text()
  expect(source).toContain('readonly view?: "focus" | "board" | "timeline"')
  expect(source).not.toContain('role="tabpanel"')
  expect(source).not.toContain("data-session-view")
  expect(source).not.toContain("ATELIER_PANEL_ID")
})

test("folder selection relies on openWorkspace invalidation instead of triggering a duplicate refetch", async () => {
  const source = await Bun.file(new URL("new-session.tsx", import.meta.url)).text()
  const onSelect = source.match(/<RemotePathPicker[\s\S]*?onSelect=\{([\s\S]*?)\}\s*\/>/)?.[1] ?? ""
  expect(onSelect).toContain("selection.workspaceID")
  expect(onSelect).not.toContain("listed().refetch()")
})

test("formatElapsed formats seconds, minutes and hours deterministically", () => {
  expect(formatElapsed(0)).toBe("0s")
  expect(formatElapsed(-5_000)).toBe("0s")
  expect(formatElapsed(42_000)).toBe("42s")
  expect(formatElapsed(125_000)).toBe("2m 05s")
  expect(formatElapsed(3_725_000)).toBe("1h 02m")
})

test("landingFocusSummary reflects connection, repositories, sessions and active task counts without Simulated copy", () => {
  expect(landingFocusSummary({ connected: false, connectionDetail: "Offline", repositoryCount: 0, sessionCount: 0, activeCount: 0, machineName: "Mac" })).toEqual({
    eyebrow: "DISCONNECTED",
    headline: "Connect to start",
    detail: "Offline",
    tone: "waiting",
  })
  expect(landingFocusSummary({ connected: true, repositoryCount: 0, sessionCount: 0, activeCount: 0, machineName: "MacBook Pro" })).toEqual({
    eyebrow: "WORKSPACE IDLE",
    headline: "No active tasks",
    detail: "0 repositories · No sessions yet · MacBook Pro",
    tone: "idle",
  })
  expect(landingFocusSummary({ connected: true, repositoryCount: 1, sessionCount: 2, activeCount: 0 })).toEqual({
    eyebrow: "WORKSPACE READY",
    headline: "Ready for a new session",
    detail: "1 repository · 2 sessions",
    tone: "idle",
  })
  const running = landingFocusSummary({ connected: true, repositoryCount: 2, sessionCount: 3, activeCount: 3, machineName: "Studio" })
  expect(running).toEqual({
    eyebrow: "RUNNING NOW",
    headline: "3 active tasks",
    detail: "2 repositories · 3 sessions · Studio",
    tone: "running",
  })
  expect(running.detail).not.toContain("Simulated")
  expect(landingFocusSummary({ connected: true, repositoryCount: 1, sessionCount: 1, activeCount: 1 }).headline).toBe("1 active task")
})

test("landingActiveRows keeps only factual nonterminal subagents, running shells and running root sessions", () => {
  const rows = landingActiveRows({
    tasks: [
      { sessionID: "child_run", description: "Audit routes", agent: "zeus", state: "running", startedAt: now - 30_000, updatedAt: now - 5_000, machineName: "Mac", branch: "main" },
      { sessionID: "child_done", description: "Old task", agent: "zeus", state: "completed", startedAt: now - 90_000, updatedAt: now - 60_000 },
    ],
    shells: [
      { id: "sh_live", ownerID: "child_run", ownerAgent: "zeus", command: "bun test", status: "running", startedAt: now - 12_000, cwd: "/work/app", machineName: "Mac" },
      { id: "sh_done", ownerID: "child_run", command: "echo ok", status: "exited", startedAt: now - 90_000 },
    ],
    sessions: [
      session("ses_live", { running: true, activeAt: now - 45_000, directory: "/work/app" }),
      session("ses_child_live", { parentID: "ses_live", running: true, activeAt: now - 10_000 }),
      session("ses_idle", { running: false, activeAt: now - 10_000 }),
      session("ses_archived", { running: true, archived: true }),
    ],
    workspaceLabel: (item) => item.directory === "/work/app" ? "app" : "No workspace",
  })
  expect(rows.map((row) => [row.group, row.id, row.openSessionID, row.title])).toEqual([
    ["Subagent", "child_run", "child_run", "zeus"],
    ["Shell", "sh_live", "child_run", "zeus"],
    ["Session", "ses_live", "ses_live", "Session ses_live"],
  ])
  expect(rows[0]?.meta).toBe("Mac / main")
  expect(rows[1]?.description).toBe("bun test")
  expect(rows[2]?.meta).toBe("app")
})

test("Focus landing replaces LivingCanvas and centered greeting with pixel scenery, 91% / 850 width and anchored dock", async () => {
  const [source, overview, css] = await Promise.all([
    Bun.file(new URL("new-session.tsx", import.meta.url)).text(),
    Bun.file(new URL("workspace-overview.tsx", import.meta.url)).text(),
    Bun.file(new URL("landing.css", import.meta.url)).text(),
  ])
  expect(source).not.toContain("LivingCanvas")
  expect(overview).not.toContain("LivingCanvas")
  expect(overview).toContain("focus-scenery")
  expect(overview).toContain('viewBox="0 0 300 100"')
  expect(overview).toContain('shape-rendering="crispEdges"')
  expect(source).toContain("landing__dock")
  expect(source).toContain("landing-workspaces")
  expect(source).toContain("landing-recent")
  expect(css).toContain("min(91%, 850px)")
  expect(css).toMatch(/\.landing__dock\s*\{[^}]*margin-block-start:\s*auto/)
  expect(css).not.toMatch(/\.landing__dock\s*\{[^}]*position:\s*sticky/)
  expect(css).not.toContain(".living-canvas")
})
