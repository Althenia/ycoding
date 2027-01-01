import { expect, test } from "bun:test"
import { LANDING_SUGGESTIONS, applyNewSessionFocusSuggestion, applySelectedFocusSuggestion, contextualFocusSuggestions, fillEmptyFocusDraft, formatElapsed, formatLiveElapsed, landingActiveRows, landingEmptyState, landingFocusSummary, landingGreeting, livingCanvasLive, recentSessionCards, relativeTime } from "./landing-model"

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

test("a paused task remains in the active inventory without a running clock", () => {
  const rows = landingActiveRows({
    tasks: [{ sessionID: "ses_paused", description: "Audit routes", state: "paused", startedAt: now - 30_000, updatedAt: now }],
    sessions: [], workspaceLabel: () => "Workspace",
  })
  expect(rows).toMatchObject([{ id: "ses_paused", running: false, statusLabel: "Paused" }])
  expect(formatLiveElapsed(rows[0]!, now + 60_000)).toBe("Paused")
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

test("landingActiveRows resolves factual owners for subagents, shells and running sessions and rejects removed or unreported timestamps", () => {
  const rows = landingActiveRows({
    tasks: [
      { sessionID: "child_lead", parentID: "ses_root", description: "Coordinate audit", agent: "architech", state: "supervising", startedAt: now - 90_000, updatedAt: now - 5_000, machineName: "Mac", branch: "main" },
      { sessionID: "child_worker", parentID: "child_lead", description: "Check routes", agent: "zeus", state: "running", startedAt: now - 30_000, updatedAt: now - 2_000, machineName: "Mac", branch: "feat/focus" },
      { sessionID: "child_wait", parentID: "ses_root", description: "Wait on review", agent: "omoikane", state: "waiting", startedAt: 0, updatedAt: 0 },
    ],
    shells: [
      { id: "sh_from_task", ownerID: "child_worker", command: "cargo test", status: "running", startedAt: now - 15_000, cwd: "/work/app", machineName: "Mac" },
      { id: "sh_titled", ownerID: "ses_root", ownerTitle: "Build runner", ownerAgent: "architech", command: "bun run lint", status: "running", startedAt: now - 8_000, cwd: "/work/app", machineName: "Mac" },
      { id: "sh_no_stamp", ownerID: "ses_unlisted", command: "watch", status: "running", startedAt: 0 },
    ],
    sessions: [
      session("ses_root", { title: "Release audit", agent: "architech", running: false, activeAt: now - 60_000, directory: "/work/app" }),
      session("ses_removed", { running: true, removed: true, activeAt: now - 10_000 }),
      session("ses_zero", { running: true, updatedAt: 0 }),
    ],
    activeRunningSessionID: "ses_root",
    activeRunningStartedAt: now - 18_000,
    workspaceLabel: (item) => item.directory === "/work/app" ? "app" : "No workspace",
  })
  expect(rows.map((row) => ({ group: row.group, id: row.id, title: row.title, owner: row.owner, meta: row.meta, running: row.running, startedAt: row.startedAt }))).toEqual([
    { group: "Subagent", id: "child_lead", title: "architech", owner: "architech", meta: "Mac / main", running: true, startedAt: now - 90_000 },
    { group: "Subagent", id: "child_worker", title: "zeus", owner: "architech", meta: "Mac / feat/focus / architech", running: true, startedAt: now - 30_000 },
    { group: "Subagent", id: "child_wait", title: "omoikane", owner: "architech", meta: "architech", running: false, startedAt: undefined },
    { group: "Shell", id: "sh_from_task", title: "zeus", owner: "zeus", meta: "/work/app / Mac", running: true, startedAt: now - 15_000 },
    { group: "Shell", id: "sh_titled", title: "Build runner", owner: "Build runner", meta: "/work/app / Mac / architech", running: true, startedAt: now - 8_000 },
    { group: "Shell", id: "sh_no_stamp", title: "Shell", owner: undefined, meta: "", running: true, startedAt: undefined },
    { group: "Session", id: "ses_root", title: "Release audit", owner: "architech", meta: "app / architech", running: true, startedAt: now - 18_000 },
    { group: "Session", id: "ses_zero", title: "Session ses_zero", owner: undefined, meta: "", running: true, startedAt: undefined },
  ])
})

test("formatLiveElapsed renders ticking durations only for running rows with valid start timestamps", () => {
  expect(formatLiveElapsed({ running: true, startedAt: now - 42_000, statusLabel: "Running" }, now)).toBe("42s")
  expect(formatLiveElapsed({ running: true, startedAt: now - 42_000, statusLabel: "Running" }, now + 3_000)).toBe("45s")
  expect(formatLiveElapsed({ running: false, startedAt: now - 42_000, statusLabel: "Waiting" }, now)).toBe("Waiting")
  expect(formatLiveElapsed({ running: true, startedAt: undefined, statusLabel: "Running" }, now)).toBe("Running")
  expect(formatLiveElapsed({ running: true, startedAt: 0, statusLabel: "Running" }, now)).toBe("Running")
})

test("contextualFocusSuggestions distinguishes true empty, workspace ready, running work, and selected empty sessions", () => {
  const trueEmpty = contextualFocusSuggestions({ selected: false, activeCount: 0, hasWorkspace: false })
  const workspaceReady = contextualFocusSuggestions({ selected: false, activeCount: 0, hasWorkspace: true })
  const landingRunning = contextualFocusSuggestions({ selected: false, activeCount: 2, hasWorkspace: true })
  const selectedEmptyStandalone = contextualFocusSuggestions({ selected: true, activeCount: 0, hasWorkspace: false })
  const selectedEmptyBound = contextualFocusSuggestions({ selected: true, activeCount: 0, hasWorkspace: true })
  const selectedEmptyRunning = contextualFocusSuggestions({ selected: true, activeCount: 1, hasWorkspace: true })

  for (const list of [trueEmpty, workspaceReady, landingRunning, selectedEmptyStandalone, selectedEmptyBound, selectedEmptyRunning]) {
    expect(list.length).toBe(4)
    expect(new Set(list.map((item) => item.title)).size).toBe(4)
    expect(new Set(list.map((item) => item.kind)).size).toBe(4)
    expect(list.every((item) => item.title.trim() !== "" && item.hint.trim() !== "" && !item.hint.includes("\n"))).toBe(true)
    expect(list.some((item) => item.title.includes("Meeting") || item.title.includes("bicycle"))).toBe(false)
  }

  expect(workspaceReady).toEqual(LANDING_SUGGESTIONS)
  expect(trueEmpty).not.toEqual(workspaceReady)
  expect(trueEmpty[0]?.title).toBe("Plan a new task")
  expect(landingRunning[0]?.title).toBe("Summarize active tasks")
  expect(selectedEmptyBound).toEqual(LANDING_SUGGESTIONS)
  expect(selectedEmptyStandalone).not.toEqual(selectedEmptyBound)
  expect(selectedEmptyStandalone).not.toEqual(trueEmpty)
  expect(selectedEmptyRunning[0]?.title).toBe("Summarize active tasks")
})

test("fillEmptyFocusDraft fills only empty drafts and never overwrites typed text or whitespace", () => {
  expect(fillEmptyFocusDraft(undefined, "Explain this repository")).toEqual({ filled: true, text: "Explain this repository" })
  expect(fillEmptyFocusDraft("", "Explain this repository")).toEqual({ filled: true, text: "Explain this repository" })
  expect(fillEmptyFocusDraft("Already typed", "Explain this repository")).toEqual({ filled: false, text: "Already typed" })
  expect(fillEmptyFocusDraft(" ", "Explain this repository")).toEqual({ filled: false, text: " " })
  expect(fillEmptyFocusDraft("  \n\t", "Explain this repository")).toEqual({ filled: false, text: "  \n\t" })
  expect(fillEmptyFocusDraft("", "")).toEqual({ filled: false, text: "" })
})

test("applySelectedFocusSuggestion is fill-only for the intended session and preserves existing drafts including whitespace", () => {
  const drafts: Record<string, string> = { ses_other: "keep other" }
  const writes: { readonly sessionID: string; readonly text: string }[] = []
  const setDraft = (sessionID: string, text: string) => {
    writes.push({ sessionID, text })
    drafts[sessionID] = text
  }

  expect(applySelectedFocusSuggestion({
    targetSessionID: "ses_target",
    activeSessionID: "ses_target",
    composerSessionID: "ses_target",
    viewSessionID: "ses_target",
    managedChild: false,
    readDraft: (id) => drafts[id],
    suggestion: "Outline the approach",
    setDraft,
  })).toBe(true)
  expect(writes).toEqual([{ sessionID: "ses_target", text: "Outline the approach" }])
  expect(drafts).toEqual({ ses_other: "keep other", ses_target: "Outline the approach" })

  expect(applySelectedFocusSuggestion({
    targetSessionID: "ses_target",
    activeSessionID: "ses_target",
    composerSessionID: "ses_target",
    viewSessionID: "ses_target",
    managedChild: false,
    readDraft: (id) => drafts[id],
    suggestion: "Debug an issue",
    setDraft,
  })).toBe(false)
  expect(writes).toHaveLength(1)
  expect(drafts.ses_target).toBe("Outline the approach")

  drafts.ses_space = "   "
  expect(applySelectedFocusSuggestion({
    targetSessionID: "ses_space",
    activeSessionID: "ses_space",
    composerSessionID: "ses_space",
    viewSessionID: "ses_space",
    managedChild: false,
    readDraft: (id) => drafts[id],
    suggestion: "Review a draft",
    setDraft,
  })).toBe(false)
  expect(writes).toHaveLength(1)
  expect(drafts.ses_space).toBe("   ")

  expect(applySelectedFocusSuggestion({
    targetSessionID: "ses_stale",
    activeSessionID: "ses_current",
    composerSessionID: "ses_current",
    viewSessionID: "ses_current",
    managedChild: false,
    readDraft: (id) => drafts[id],
    suggestion: "Design test cases",
    setDraft,
  })).toBe(false)

  expect(applySelectedFocusSuggestion({
    targetSessionID: "ses_child",
    activeSessionID: "ses_child",
    composerSessionID: "ses_parent",
    viewSessionID: "ses_child",
    managedChild: true,
    readDraft: (id) => drafts[id],
    suggestion: "Design test cases",
    setDraft,
  })).toBe(false)

  expect(applySelectedFocusSuggestion({
    targetSessionID: "ses_target_mismatch",
    activeSessionID: "ses_target_mismatch",
    composerSessionID: "ses_target_mismatch",
    viewSessionID: "ses_other",
    managedChild: false,
    readDraft: (id) => drafts[id],
    suggestion: "Design test cases",
    setDraft,
  })).toBe(false)

  expect(writes).toHaveLength(1)
  expect(drafts.ses_other).toBe("keep other")
})

test("applyNewSessionFocusSuggestion checks current draft at mutation boundary and never overwrites typed text or whitespace", () => {
  let draft = ""
  const updateDraft = (updater: (current: string) => string) => { draft = updater(draft) }

  expect(applyNewSessionFocusSuggestion({ creating: false, suggestion: "Plan a new task", updateDraft })).toBe(true)
  expect(draft).toBe("Plan a new task")

  expect(applyNewSessionFocusSuggestion({ creating: false, suggestion: "Debug an error", updateDraft })).toBe(false)
  expect(draft).toBe("Plan a new task")

  draft = " \n"
  expect(applyNewSessionFocusSuggestion({ creating: false, suggestion: "Review a change", updateDraft })).toBe(false)
  expect(draft).toBe(" \n")

  draft = ""
  expect(applyNewSessionFocusSuggestion({ creating: true, suggestion: "Draft test cases", updateDraft })).toBe(false)
  expect(draft).toBe("")
})
