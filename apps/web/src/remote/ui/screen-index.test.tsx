import { describe, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import {
  SCREEN_COUNT,
  SCREEN_DESIGN_REVISION,
  SCREEN_GROUPS,
  SCREEN_LIST,
  checkedCount,
  dispatchScreenEvent,
  dispatchScreenRouteEvent,
  filterScreenGroups,
  firstUnchecked,
  formatScreenHash,
  isFilesScreenNumber,
  isRoutableScreenNumber,
  isSettingsScreenNumber,
  isSurfaceScreenNumber,
  isUsageReportScreenNumber,
  isValidScreenNumber,
  parseScreenHash,
  primaryReviewAction,
  readReviewedScreens,
  screenByNumber,
  screenReviewKey,
  shouldShowOpsNav,
  stepScreen,
  toggleReviewed,
  writeReviewedScreens,
} from "./screen-index-model"
import { AudioAccessPages, ScreenIndexDialog, ScreenReviewBar, SuitePages, WorkspaceOpsNav } from "./screen-index"

const EXPECTED_GROUPS = [
  ["Workspace", ["Focus & composer", "Board", "Timeline", "Sessions", "Activity", "Settings"]],
  ["Projects & team", ["Projects", "Team tree", "Subagents", "Shells", "Agent detail", "Shell output", "Running tasks"]],
  ["Context & usage", ["Context window", "Tool breakdown", "Token usage", "Spend & quotas"]],
  ["Conversation", ["3D assembly", "Rollout sliders", "Artifacts", "Changes", "Review"]],
  ["Meetings", ["Meeting home", "Live transcript", "Pause & resume", "Ask about meeting", "Recap & actions"]],
  ["Voice & Mac", ["Gemini Live", "OpenAI Realtime", "Persona & sounds", "Live Control", "Active pill", "Draw on screen"]],
  ["Composer controls", ["Attachments", "Model picker", "Voice commands", "Meeting shortcuts", "More tools"]],
  ["Detail controls", ["Machine filter", "Agent context", "Compaction", "Meeting sources", "Drawing tools"]],
  ["Recovery", ["Model list offline", "Interrupted update", "Voice busy", "Disconnected audio", "Mac access off"]],
  ["Settings pages", ["Appearance", "Workspace", "Notifications", "Keyboard shortcuts", "Office", "Models & providers", "Agents & skills", "Voice & audio", "Meetings", "Live Control", "Machine & pairing", "Integrations", "Privacy & permissions", "App & diagnostics", "Account & devices"]],
  ["Access & navigation", ["Start YCoding", "Sign in", "Workspace invitation", "Pair a device", "Connection recovery", "Command palette", "Notifications inbox"]],
  ["Session tools", ["Session library", "New chat location", "Manage session", "Side chats", "Pending messages", "Session goal", "Profile & effort", "Prompt map", "Tool details", "Cue & Recall"]],
  ["Project coordination", ["Workspaces", "New project", "Project Home", "Project members", "Project settings", "Swarm board", "Office floor"]],
  ["Decisions & recovery", ["Team review", "Agent question", "Structured request", "Guardrail decision", "Access request", "Restart recovery", "Decision history", "Skill conflict"]],
  ["Files & results", ["Workspace files", "Compare revisions", "Restore changes", "Artifact viewer", "MCP app"]],
  ["Management", ["System overview", "Provider registry", "Provider accounts", "MCP servers", "Skills", "Plugins", "Dots", "Browser targets", "Machine manager", "Runtime diagnostics", "Updates"]],
  ["Audio & access", ["Voice conversation", "Meeting translation", "Meeting without speech", "Mac setup", "Manual takeover"]],
  ["Usage reports", ["Usage overview", "Models", "Daily usage", "Hourly usage", "Monthly usage", "Session usage", "Project usage", "Performance stats", "Agent usage", "Prompt usage", "Task usage", "Model incidents", "Provider limits"]],
  ["Component states", ["Buttons & feedback", "Inputs & selectors", "Loading & recovery", "Overlays & sheets", "Composer states", "Motion & typography"]],
] as const

function memoryStorage() {
  const map = new Map<string, string>()
  return {
    getItem: (key: string) => map.get(key) ?? null,
    setItem: (key: string, value: string) => { map.set(key, value) },
    map,
  }
}

describe("screen index model", () => {
  test("contains all 19 groups and 135 literal CSV screens in exact unique order", () => {
    expect(SCREEN_DESIGN_REVISION).toBe("v3")
    expect(SCREEN_COUNT).toBe(135)
    expect(SCREEN_GROUPS.length).toBe(19)
    expect(SCREEN_LIST.length).toBe(135)
    expect(new Set(SCREEN_LIST.map((item) => item.number)).size).toBe(135)
    expect(SCREEN_GROUPS.map((group) => [group.title, group.items.map((item) => item.name)])).toEqual(
      EXPECTED_GROUPS.map(([title, items]) => [title, [...items]]),
    )
    expect(SCREEN_LIST.map((item) => item.number)).toEqual(Array.from({ length: 135 }, (_, index) => index + 1))
    expect(screenByNumber(1)?.name).toBe("Focus & composer")
    expect(screenByNumber(48)?.name).toBe("Mac access off")
    expect(screenByNumber(96)?.name).toBe("Workspace files")
    expect(screenByNumber(100)?.name).toBe("MCP app")
    expect(screenByNumber(117)?.name).toBe("Usage overview")
    expect(screenByNumber(129)?.name).toBe("Provider limits")
    expect(screenByNumber(135)?.name).toBe("Motion & typography")
    expect(screenByNumber(0)).toBeUndefined()
    expect(screenByNumber(136)).toBeUndefined()
  })

  test("persists local v3 manual review marks scoped per user and device", () => {
    const storage = memoryStorage()
    const keyA = screenReviewKey("usr_1", "dev_1")
    const keyB = screenReviewKey("usr_1", "dev_2")
    const keyC = screenReviewKey("usr_2", "dev_1")
    expect(keyA).toBe("ycoding.screen-review:v3:usr_1:dev_1")
    expect(new Set([keyA, keyB, keyC]).size).toBe(3)

    let reviewed = toggleReviewed(new Set<number>(), 1)
    reviewed = toggleReviewed(reviewed, 96)
    reviewed = toggleReviewed(reviewed, 129)
    reviewed = toggleReviewed(reviewed, 135)
    reviewed = toggleReviewed(reviewed, 136)
    expect(checkedCount(reviewed)).toBe(4)
    expect(writeReviewedScreens(storage, keyA, reviewed)).toBe(true)
    expect([...readReviewedScreens(storage, keyA)].sort((a, b) => a - b)).toEqual([1, 96, 129, 135])
    expect([...readReviewedScreens(storage, keyB)]).toEqual([])
    expect([...readReviewedScreens(storage, keyC)]).toEqual([])

    storage.setItem(keyB, "not-json")
    expect([...readReviewedScreens(storage, keyB)]).toEqual([])
    storage.setItem(keyC, JSON.stringify([0, 2, 99, 135, 136, "3", 2.5]))
    expect([...readReviewedScreens(storage, keyC)].sort((a, b) => a - b)).toEqual([2, 99, 135])
  })

  test("steps with wraparound across 135 and chooses Start review, Continue or Recheck all", () => {
    expect(stepScreen(1, -1)).toBe(135)
    expect(stepScreen(135, 1)).toBe(1)
    expect(stepScreen(96, 1)).toBe(97)
    expect(stepScreen(117, -1)).toBe(116)

    expect(firstUnchecked(new Set())).toBe(1)
    expect(primaryReviewAction(new Set())).toEqual({ kind: "start", label: "Start review", target: 1 })
    expect(primaryReviewAction(new Set([1, 2]))).toEqual({ kind: "continue", label: "Continue", target: 3 })
    const all = new Set(Array.from({ length: 135 }, (_, index) => index + 1))
    expect(firstUnchecked(all)).toBeUndefined()
    expect(primaryReviewAction(all)).toEqual({ kind: "recheck", label: "Recheck all" })
  })

  test("filters groups and entries by label, group title, and number", () => {
    const empty = filterScreenGroups(SCREEN_GROUPS, "   ")
    expect(empty.matchCount).toBe(135)
    expect(empty.groups.length).toBe(19)

    const byName = filterScreenGroups(SCREEN_GROUPS, "mcp app")
    expect(byName.matchCount).toBe(1)
    expect(byName.groups.map((group) => group.items.map((item) => item.number))).toEqual([[100]])

    const byGroup = filterScreenGroups(SCREEN_GROUPS, "usage reports")
    expect(byGroup.matchCount).toBe(13)
    expect(byGroup.groups.map((group) => group.title)).toEqual(["Usage reports"])

    const byNumber = filterScreenGroups(SCREEN_GROUPS, "129")
    expect(byNumber.matchCount).toBe(1)
    expect(byNumber.groups[0]?.items[0]?.name).toBe("Provider limits")

    const byPadded = filterScreenGroups(SCREEN_GROUPS, "07")
    expect(byPadded.matchCount).toBeGreaterThanOrEqual(2)
    expect(byPadded.groups.flatMap((group) => group.items.map((item) => item.number))).toContain(7)

    const none = filterScreenGroups(SCREEN_GROUPS, "zzz-no-such-screen")
    expect(none.matchCount).toBe(0)
    expect(none.groups).toEqual([])
  })

  test("parses and formats #screen/N hashes strictly within 1..135", () => {
    expect(parseScreenHash("#screen/1")).toBe(1)
    expect(parseScreenHash("#screen/96")).toBe(96)
    expect(parseScreenHash("#screen/129")).toBe(129)
    expect(parseScreenHash("#screen/135")).toBe(135)
    expect(formatScreenHash(1)).toBe("#screen/1")
    expect(formatScreenHash(135)).toBe("#screen/135")
    for (const invalid of ["", "#", "#screen/", "#screen/0", "#screen/01", "#screen/136", "#screen/-1", "#screen/abc", "#settings/appearance", "#terminal/1"]) {
      expect(parseScreenHash(invalid)).toBeUndefined()
    }
  })

  test("dispatches 1-based ycoding-screen CustomEvent for all 1..135 and ignores invalid numbers", () => {
    const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
    const fakeWindow = new EventTarget()
    Object.defineProperty(globalThis, "window", { configurable: true, value: fakeWindow })
    const received: number[] = []
    const listener = (event: Event) => {
      if (event instanceof CustomEvent && typeof event.detail === "number") received.push(event.detail)
    }
    fakeWindow.addEventListener("ycoding-screen", listener)
    try {
      for (const screen of [1, 18, 48, 49, 63, 81, 87, 96, 100, 101, 111, 112, 115, 116, 117, 129, 130, 135]) {
        expect(isValidScreenNumber(screen)).toBe(true)
        expect(isRoutableScreenNumber(screen)).toBe(true)
        expect(dispatchScreenEvent(screen)).toBe(true)
        expect(dispatchScreenRouteEvent(screen)).toBe(true)
      }
      for (const invalid of [0, -1, 136, 1.5, Number.NaN, "1", null, undefined]) {
        expect(isValidScreenNumber(invalid)).toBe(false)
        expect(isRoutableScreenNumber(invalid)).toBe(false)
      }
      expect(dispatchScreenEvent(0)).toBe(false)
      expect(dispatchScreenEvent(136)).toBe(false)
      expect(dispatchScreenRouteEvent(136)).toBe(false)
      expect(received.length).toBe(36)
    } finally {
      fakeWindow.removeEventListener("ycoding-screen", listener)
      if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
      else Reflect.deleteProperty(globalThis, "window")
    }
  })

  test("keeps semantic screen range classifiers distinct within 1..135", () => {
    for (const screen of [49, 55, 63, 101, 105, 111]) {
      expect(isSettingsScreenNumber(screen)).toBe(true)
      expect(isFilesScreenNumber(screen)).toBe(false)
      expect(isUsageReportScreenNumber(screen)).toBe(false)
    }
    for (const screen of [81, 82, 83, 84, 85, 86, 87, 112, 115, 116]) {
      expect(isSurfaceScreenNumber(screen)).toBe(true)
      expect(isSettingsScreenNumber(screen)).toBe(false)
    }
    for (const screen of [96, 97, 98, 99, 100]) {
      expect(isFilesScreenNumber(screen)).toBe(true)
      expect(isUsageReportScreenNumber(screen)).toBe(false)
    }
    for (const screen of [117, 118, 124, 129]) {
      expect(isUsageReportScreenNumber(screen)).toBe(true)
      expect(isFilesScreenNumber(screen)).toBe(false)
    }
    expect(isFilesScreenNumber(95)).toBe(false)
    expect(isFilesScreenNumber(101)).toBe(false)
    expect(isUsageReportScreenNumber(116)).toBe(false)
    expect(isUsageReportScreenNumber(130)).toBe(false)
  })

  test("hides #opsNav for Files/results (#96-100), Usage reports (#117-129), active /remote/usage, Settings, audio, and floor desks", () => {
    const base = { audioActive: false, settingsVisible: false, floorDesks: false, usageActive: false, reviewAt: undefined as number | undefined }
    expect(shouldShowOpsNav(base)).toBe(true)
    expect(shouldShowOpsNav({ ...base, reviewAt: 1 })).toBe(true)
    expect(shouldShowOpsNav({ ...base, reviewAt: 16 })).toBe(true)
    expect(shouldShowOpsNav({ ...base, reviewAt: 17 })).toBe(true)
    expect(shouldShowOpsNav({ ...base, reviewAt: 21 })).toBe(true)
    expect(shouldShowOpsNav({ ...base, audioActive: true })).toBe(false)
    expect(shouldShowOpsNav({ ...base, settingsVisible: true })).toBe(false)
    expect(shouldShowOpsNav({ ...base, floorDesks: true })).toBe(false)
    expect(shouldShowOpsNav({ ...base, usageActive: true })).toBe(false)
    for (const screen of [96, 97, 98, 99, 100, 117, 118, 123, 128, 129]) {
      expect(shouldShowOpsNav({ ...base, reviewAt: screen })).toBe(false)
    }
  })
})

describe("screen index components", () => {
  test("WorkspaceOpsNav renders all 7 controls with live counts and omits unreported counts", () => {
    const withCounts = renderToString(() => (
      <WorkspaceOpsNav
        active="projects"
        subagents={{ count: 2, partial: false }}
        shells={{ count: 1, partial: true }}
        contextPercent={42}
        onNavigate={() => {}}
        onOpenScreens={() => {}}
      />
    ))
    expect(withCounts).toContain('id="opsNav"')
    expect(withCounts).toContain("Projects")
    expect(withCounts).toContain("Team")
    expect(withCounts).toContain("Subagents")
    expect(withCounts).toContain("2</small>")
    expect(withCounts).toContain("Shells")
    expect(withCounts).toContain("1+</small>")
    expect(withCounts).toContain("Context")
    expect(withCounts).toContain("42%</small>")
    expect(withCounts).toContain("Usage")
    expect(withCounts).toContain("Screens")
    expect(withCounts).toContain('aria-pressed="true"')

    const withoutCounts = renderToString(() => (
      <WorkspaceOpsNav
        active={undefined}
        subagents={undefined}
        shells={undefined}
        contextPercent={undefined}
        onNavigate={() => {}}
        onOpenScreens={() => {}}
      />
    ))
    expect(withoutCounts).toContain("Subagents")
    expect(withoutCounts).toContain("Shells")
    expect(withoutCounts).toContain("Context")
    expect(withoutCounts).not.toContain("<small>")
  })

  test("ScreenIndexDialog renders search input, all 19 groups, 135 screens, Continue and Recheck all", () => {
    const partial = renderToString(() => (
      <ScreenIndexDialog
        open={true}
        reviewAt={2}
        reviewed={new Set([1, 2])}
        onJump={() => {}}
        onToggleCheck={() => {}}
        onRecheckAll={() => {}}
        onClose={() => {}}
      />
    ))
    expect(partial).toContain('id="directory"')
    expect(partial).toContain('id="idxQ"')
    expect(partial).toContain('placeholder="Find a screen or component"')
    expect(partial).toContain("2 of 135 checked")
    expect(partial.match(/<section aria-label="/g)?.length).toBe(19)
    expect(partial.match(/class="screen-link(?: here)?"/g)?.length).toBe(135)
    expect(partial).toContain("screen-link here")
    expect(partial).toContain("Continue")
    expect(partial).toContain('data-screen="18"')
    expect(partial).toContain('data-screen="96"')
    expect(partial).toContain('data-screen="100"')
    expect(partial).toContain('data-screen="117"')
    expect(partial).toContain('data-screen="129"')
    expect(partial).toContain('data-screen="135"')
    expect(partial).toContain('aria-label="Check 3D assembly"')
    expect(partial).toContain('aria-label="Check Motion &amp; typography"')
    expect(partial).toContain("Checks stay in this browser")

    const complete = renderToString(() => (
      <ScreenIndexDialog
        open={true}
        reviewAt={135}
        reviewed={new Set(Array.from({ length: 135 }, (_, index) => index + 1))}
        onJump={() => {}}
        onToggleCheck={() => {}}
        onRecheckAll={() => {}}
        onClose={() => {}}
      />
    ))
    expect(complete).toContain("135 of 135 checked")
    expect(complete).toContain("Recheck all")
  })

  test("ScreenReviewBar renders current position out of 135, title, check toggle and stepping controls", () => {
    const html = renderToString(() => (
      <ScreenReviewBar
        reviewAt={1}
        checked={false}
        onOpenIndex={() => {}}
        onToggleCheck={() => {}}
        onStep={() => {}}
        onExit={() => {}}
      />
    ))
    expect(html).toContain('id="checkBar"')
    expect(html).toContain("1 / 135")
    expect(html).toContain("Focus &amp; composer")
    expect(html).toContain('data-action="screens"')
    expect(html).toContain('data-action="check"')
    expect(html).toContain('data-action="prev"')
    expect(html).toContain('data-action="next"')
    expect(html).toContain('data-action="exit"')

    const hidden = renderToString(() => (
      <ScreenReviewBar
        reviewAt={undefined}
        checked={false}
        onOpenIndex={() => {}}
        onToggleCheck={() => {}}
        onStep={() => {}}
        onExit={() => {}}
      />
    ))
    expect(hidden).not.toContain("checkBar")
  })

  test("SuitePages renders the shared searchable suite rail for #71 and #117-129 and preserves AudioAccessPages", () => {
    const library = renderToString(() => (
      <SuitePages
        screen={71}
        group="Session tools"
        wide
        hideHeading
        onNavigate={() => {}}
        onIndex={() => {}}
        onCommands={() => {}}
      >
        <div>Session library body</div>
      </SuitePages>
    ))
    expect(library).toContain('class="preferences suite-page suite-page--wide"')
    expect(library).toContain('aria-label="Session tools"')
    expect(library).toContain('placeholder="Find a page"')
    expect(library).toContain('aria-current="page"')
    expect(library).toContain("Session library")
    expect(library).toContain("Usage overview")
    expect(library).toContain("Screen index")
    expect(library).toContain("All pages")
    expect(library).toContain("Session library body")
    expect(library).not.toContain("<h1")

    const usage = renderToString(() => (
      <SuitePages
        screen={117}
        group="Usage reports"
        wide
        hideHeading
        onNavigate={() => {}}
        onIndex={() => {}}
        onCommands={() => {}}
      >
        <div>Usage overview body</div>
      </SuitePages>
    ))
    expect(usage).toContain('aria-label="Usage reports"')
    expect(usage).toContain('aria-current="page"')
    expect(usage).toContain("Usage overview body")

    const audio = renderToString(() => (
      <AudioAccessPages
        screen={115}
        onNavigate={() => {}}
        onIndex={() => {}}
        onCommands={() => {}}
      >
        <div>Mac setup body</div>
      </AudioAccessPages>
    ))
    expect(audio).toContain('class="preferences audio-access"')
    expect(audio).toContain("Audio &amp; access")
    expect(audio).toContain("Mac setup")
    expect(audio).toContain("Mac setup body")
  })
})
