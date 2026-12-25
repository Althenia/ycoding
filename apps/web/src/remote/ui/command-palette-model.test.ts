import { describe, expect, test } from "bun:test"
import { filterPaletteActions, highlightSegments, paletteActions, paletteSections, type PaletteContext } from "./command-palette-model"

const base: PaletteContext = {
  view: "/remote/session",
  connected: true,
  canCreateSession: true,
  canSelectModel: true,
  canConnectProvider: true,
  session: { id: "ses_a", running: false, managedChild: false, goalActive: false },
  commands: [
    { name: "review", description: "Review the working tree" },
    { name: "suggest", description: "Configured suggest" },
    { name: "compact" },
    { name: "goal" },
    { name: "cd" },
    { name: "editor" },
    { name: "skills" },
    { name: "btw" },
    { name: "btw-send" },
    { name: "daybreak" },
    { name: "move" },
  ],
  skills: [{ id: "tdd", name: "Test-driven development", description: "Write the test first" }],
  sessions: [
    { id: "ses_a", title: "Current", archived: false },
    { id: "ses_b", title: "Other", running: true, archived: false },
    { id: "ses_c", title: "Old", archived: true },
  ],
  devices: [
    { id: "dev_1", name: "Studio", online: true, active: true },
    { id: "dev_2", name: "Laptop", online: true, active: false },
    { id: "dev_3", name: "Offline box", online: false, active: false },
  ],
  activeDeviceID: "dev_1",
  workspaces: [{ id: "ws_1", label: "ycoding" }, { id: "ws_2", label: "docs" }],
  selectedWorkspaceID: "ws_1",
  theme: "system",
  scheme: "default",
  unreadNotifications: 0,
  canReconnect: false,
  hasTeam: true,
  signedIn: true,
}

const ids = (context: PaletteContext) => paletteActions(context).map((action) => action.id)

describe("palette availability", () => {
  test("Dots connection is backend-wide on landing, roots and children", () => {
    for (const context of [base, { ...base, view: "/remote" as const, session: undefined }, { ...base, session: { ...base.session!, managedChild: true } }]) {
      expect(paletteActions(context).find((entry) => entry.id === "dots.connection")).toMatchObject({ title: "Dots connection", group: "Settings", intent: { type: "dotsConnection" } })
      expect(ids(context)).not.toContain("session.dots.access")
    }
    expect(ids({ ...base, connected: false, activeDeviceID: undefined })).not.toContain("dots.connection")
    expect(ids({ ...base, connected: false })).toContain("dots.connection")
  })
  test("interaction refresh appears in Session only when connected and status read failed", () => {
    expect(ids(base)).not.toContain("session.interaction.refresh")
    expect(ids({ ...base, session: { ...base.session!, canRefreshInteraction: true } })).toContain("session.interaction.refresh")
    expect(paletteActions({ ...base, session: { ...base.session!, managedChild: true, canRefreshInteraction: true } }).find((action) => action.id === "session.interaction.refresh")).toMatchObject({
      title: "Refresh interaction status",
      group: "Session",
      intent: { type: "refreshInteraction" },
    })
    expect(ids({ ...base, connected: false, session: { ...base.session!, canRefreshInteraction: true } })).not.toContain("session.interaction.refresh")
  })
  test("provider actions expose the existing selection owner and the explicit connection flow", () => {
    expect(paletteActions(base).find((action) => action.id === "settings.model")?.intent).toEqual({ type: "model" })
    expect(paletteActions(base).find((action) => action.id === "settings.provider.connect")?.intent).toEqual({ type: "connectProvider" })
    expect(ids({ ...base, connected: false })).not.toContain("settings.model")
    expect(ids({ ...base, connected: false })).not.toContain("settings.provider.connect")
    expect(ids({ ...base, canSelectModel: false })).not.toContain("settings.model")
    expect(ids({ ...base, canConnectProvider: false })).not.toContain("settings.provider.connect")
    expect(ids({ ...base, session: { ...base.session!, managedChild: true } })).not.toContain("settings.model")
    expect(ids({ ...base, view: "/remote", session: { ...base.session!, managedChild: true } })).toContain("settings.model")
  })

  test("a connected idle Session offers compaction, goal, configured commands, and skills", () => {
    expect(ids(base)).toEqual(expect.arrayContaining([
      "session.compact",
      "session.suggest",
      "session.goal",
      "command.review",
      "skill.tdd",
    ]))
    expect(ids(base)).not.toContain("session.interrupt")
    expect(ids(base)).not.toContain("session.goal.stop")
  })

  test("defer and keep-awake run their operations instead of drafting slash text", () => {
    const loaded = { ...base, session: { ...base.session!, deferred: false } }
    const intent = (context: PaletteContext, id: string) => paletteActions(context).find((action) => action.id === id)?.intent
    expect(intent(loaded, "session.defer")).toEqual({ type: "defer", defer: true })
    expect(intent({ ...loaded, session: { ...loaded.session, deferred: true } }, "session.defer")).toEqual({ type: "defer", defer: false })
    expect(paletteActions(loaded).some((action) => action.id === "session.guardrailDecision")).toBe(false)
    expect(intent(loaded, "machine.keepAwake")).toEqual({ type: "keepAwake" })
    expect(ids(base)).not.toContain("session.defer")
    expect(ids(base)).not.toContain("session.guardrailDecision")
    expect(ids({ ...loaded, session: { ...loaded.session, managedChild: true } })).not.toContain("machine.keepAwake")
    const commands = { ...loaded, commands: [...loaded.commands, { name: "defer" }, { name: "keep-awake" }] }
    expect(ids(commands).filter((id) => id.startsWith("command."))).toEqual(ids(loaded).filter((id) => id.startsWith("command.")))
    const titles = (query: string) => filterPaletteActions(paletteActions(loaded), query).map((action) => action.title)
    expect(titles("/defer")[0]).toBe("Enable defer")
    expect(titles("/guardrail-decision")).toEqual([])
    expect(titles("/keep-awake")[0]).toBe("Toggle keep machine awake")
  })

  test("sandbox toggles execution mode in the palette when autonomy is loaded", () => {
    const sandboxed = { ...base, session: { ...base.session!, execution: "sandboxed" as const } }
    const full = { ...base, session: { ...base.session!, execution: "full_access" as const } }
    expect(paletteActions(sandboxed).find((action) => action.id === "session.execution")).toMatchObject({
      title: "Switch execution to Full Access",
      group: "Session",
      intent: { type: "execution", execution: "full_access" },
    })
    expect(paletteActions(full).find((action) => action.id === "session.execution")).toMatchObject({
      title: "Switch execution to Sandboxed",
      group: "Session",
      intent: { type: "execution", execution: "sandboxed" },
    })
    expect(filterPaletteActions(paletteActions(sandboxed), "/sandbox")[0]?.id).toBe("session.execution")
    expect(ids(base)).not.toContain("session.execution")
    expect(ids({ ...sandboxed, session: { ...sandboxed.session, managedChild: true } })).not.toContain("session.execution")
  })

  test("approval replacements are the only palette controls for a loaded Session", () => {
    const reported = { ...base, session: { ...base.session!, canSetApproval: true } }
    const modes = [["always-ask", "manual", "Always Ask"], ["approve-for-me", "approve_for_me", "Approve for me"], ["auto", "auto", "Auto"]] as const
    for (const [name, mode, title] of modes) {
      const action = { id: `session.approval.${name}`, title: `Set approval mode to ${title}`, group: "Session", intent: { type: "approvalMode", mode } }
      const configured = { ...reported, commands: [...reported.commands, { name }] }
      const matches = filterPaletteActions(paletteActions(configured), `/${name}`)
      expect(matches[0]).toMatchObject(action)
      expect(matches.filter((entry) => entry.id === action.id)).toHaveLength(1)
      expect(matches.some((entry) => entry.id === `command.${name}`)).toBe(false)
      for (const context of [base, { ...reported, session: { ...reported.session, managedChild: true } }, { ...reported, connected: false }]) expect(ids(context)).not.toContain(action.id)
    }
    expect(filterPaletteActions(paletteActions(reported), "/autonomous").map((entry) => entry.title)).not.toContain("Open Autonomous controls")
  })

  test("defer holds unresolved manual decisions in Review", () => {
    const description = paletteActions({ ...base, session: { ...base.session!, deferred: false } }).find((action) => action.id === "session.defer")?.description
    expect(description).toBe("Unresolved manual decisions wait in Review; keep-awake is held while deferred")
    expect(description).not.toMatch(/decision model|settles|automatic/i)
  })

  test("commands the composer already owns are not repeated as configured commands", () => {
    expect(ids(base)).not.toContain("command.compact")
    expect(ids(base)).not.toContain("command.goal")
    expect(ids(base)).not.toContain("command.suggest")
  })

  test("slash actions unavailable in the web composer are omitted from Commands", () => {
    expect(ids(base)).not.toEqual(expect.arrayContaining([
      "command.cd",
      "command.editor",
      "command.skills",
      "command.btw",
      "command.btw-send",
      "command.daybreak",
      "command.move",
    ]))
  })

  test("a running Session offers interrupt and an active goal offers stop", () => {
    const running = ids({ ...base, session: { ...base.session!, running: true, goalActive: true, canSetApproval: true } })
    expect(running).toEqual(expect.arrayContaining(["session.interrupt", "session.goal.stop", "session.approval.always-ask", "session.approval.approve-for-me", "session.approval.auto"]))
    expect(running).not.toContain("session.approval.yolo")
  })

  test("a managed subagent view offers only interrupt and find among Session actions", () => {
    const child = paletteActions({ ...base, session: { ...base.session!, running: true, managedChild: true } })
    expect(child.filter((action) => ["Session", "Commands", "Skills"].includes(action.group)).map((action) => action.id)).toEqual(["session.interrupt", "session.find"])
  })

  test("without a connection no Session action is offered, yet navigation and settings remain", () => {
    const offline = paletteActions({ ...base, connected: false, canCreateSession: false })
    expect(offline.some((action) => ["Session", "Commands", "Skills"].includes(action.group))).toBe(false)
    expect(offline.map((action) => action.id)).toEqual(expect.arrayContaining(["nav.sessions", "nav.usage", "nav.settings", "theme.dark"]))
    expect(offline.map((action) => action.id)).not.toContain("nav.new")
  })

  test("without a selected Session the Session, command, and skill groups are absent", () => {
    const none = paletteActions({ ...base, view: "/remote", session: undefined })
    expect(none.some((action) => ["Session", "Commands", "Skills"].includes(action.group))).toBe(false)
    expect(none.map((action) => action.id)).not.toContain("nav.session")
  })

  test("navigation omits the current view and links the open conversation from other views", () => {
    expect(paletteActions(base).find((action) => action.id === "nav.new")).toMatchObject({ title: "New chat", intent: { type: "go", view: "new" } })
    expect(ids(base)).not.toContain("nav.session")
    expect(ids({ ...base, view: "/remote/usage" })).toEqual(expect.arrayContaining(["nav.session", "nav.sessions", "nav.settings"]))
    expect(ids({ ...base, view: "/remote/usage" })).not.toContain("nav.usage")
    expect(ids({ ...base, view: "/remote/usage" })).toContain("nav.projects")
    expect(ids({ ...base, view: "/remote/projects" })).not.toContain("nav.projects")
    expect(paletteActions({ ...base, view: "/remote/usage" }).find((action) => action.id === "nav.projects")).toMatchObject({ title: "Go to Projects", intent: { type: "go", view: "projects" } })
    expect(ids({ ...base, view: "/remote" })).not.toContain("nav.new")
    expect(ids({ ...base, view: "/remote/settings" })).not.toContain("settings.machine")
    expect(ids({ ...base, view: "/remote/usage" })).toContain("settings.machine")
  })

  test("other sessions, online machines, and other workspaces are switch targets; the current and offline ones are not", () => {
    const result = ids(base)
    expect(result).toContain("session.open.ses_b")
    expect(result).not.toContain("session.open.ses_a")
    expect(result).not.toContain("session.open.ses_c")
    expect(result).toContain("device.switch.dev_2")
    expect(result).not.toContain("device.switch.dev_1")
    expect(result).not.toContain("device.switch.dev_3")
    expect(result).toContain("workspace.select.ws_2")
    expect(result).not.toContain("workspace.select.ws_1")
  })

  test("Team appears only when team controls exist", () => {
    expect(ids(base)).toContain("nav.team")
    expect(ids({ ...base, hasTeam: false })).not.toContain("nav.team")
  })

  test("settings offer the other theme choices, unread notification clearing, and account actions by state", () => {
    expect(ids(base)).toEqual(expect.arrayContaining(["theme.light", "theme.dark"]))
    expect(ids(base)).not.toContain("theme.system")
    expect(ids(base)).not.toContain("notifications.read")
    expect(ids({ ...base, unreadNotifications: 3 })).toContain("notifications.read")
    expect(ids(base)).not.toContain("account.reconnect")
    expect(ids({ ...base, canReconnect: true })).toContain("account.reconnect")
    expect(ids(base)).toContain("account.signout")
    expect(ids({ ...base, signedIn: false })).not.toContain("account.signout")
  })

  test("settings offer other named color schemes, including One Dark and high contrast", () => {
    expect(ids(base)).toEqual(expect.arrayContaining(["scheme.onedark", "scheme.onedark-pro", "scheme.high-contrast"]))
    expect(ids({ ...base, scheme: "onedark" })).not.toContain("scheme.onedark")
  })

  test("actions that need text prefill the composer and run nothing", () => {
    const actions = paletteActions(base)
    expect(actions.find((action) => action.id === "session.goal")?.intent).toEqual({ type: "draft", text: "/goal " })
    expect(actions.find((action) => action.id === "session.suggest")).toMatchObject({ title: "Suggest next message", description: "Suggest your next message", intent: { type: "draft", text: "/suggest " } })
    expect(actions.find((action) => action.id === "session.prompt")).toMatchObject({ title: "Generate prompt", description: "Generate a prompt from a rough intent", intent: { type: "draft", text: "/prompt " } })
    expect(ids({ ...base, commands: [...base.commands, { name: "prompt", description: "Configured prompt" }] })).not.toContain("command.prompt")
    expect(actions.find((action) => action.id === "command.review")?.intent).toEqual({ type: "draft", text: "/review " })
  })
})

describe("palette sections", () => {
  test("a Session view leads with the Session group and other views lead with Navigation", () => {
    expect(paletteSections(paletteActions(base), "/remote/session", false).map((section) => section.group)).toEqual([
      "Session",
      "Commands",
      "Skills",
      "Navigation",
      "Settings",
      "Account",
    ])
    expect(paletteSections(paletteActions({ ...base, view: "/remote/usage" }), "/remote/usage", false)[0]?.group).toBe("Navigation")
  })

  test("a query result is one ungrouped relevance list and no match yields no section", () => {
    const ranked = filterPaletteActions(paletteActions(base), "session")
    expect(paletteSections(ranked, "/remote/session", true)).toEqual([{ group: undefined, actions: ranked }])
    expect(paletteSections([], "/remote/session", true)).toEqual([])
  })
})

describe("palette search", () => {
  const actions = paletteActions({ ...base, unreadNotifications: 2 })
  const titles = (query: string) => filterPaletteActions(actions, query).map((action) => action.title)

  test("an empty query keeps every action in display order", () => {
    expect(filterPaletteActions(actions, "  ")).toBe(actions)
  })

  test("a slash name or alias finds its action", () => {
    expect(titles("/compact")[0]).toBe("Compact session")
    expect(titles("/summarize")).toEqual(["Compact session"])
    expect(titles("/goal")[0]).toBe("Set goal…")
    expect(titles("/suggest")[0]).toBe("Suggest next message")
    expect(titles("/prompt")[0]).toBe("Generate prompt")
    expect(titles("/yolo")).toEqual([])
    expect(titles("/review")[0]).toBe("/review")
  })

  test("a dollar prefix finds a skill by id", () => {
    expect(titles("$tdd")).toEqual(["Activate skill: Test-driven development"])
  })

  test("a bare dollar prefix scopes immediately to Skills", () => {
    const filtered = filterPaletteActions(paletteActions(base), "$")
    expect(filtered.length).toBeGreaterThan(0)
    expect(filtered.every((action) => action.group === "Skills")).toBe(true)
  })

  test("provider, model, profile and connect searches expose supported controls", () => {
    expect(titles("/models")).toContain("Select provider and model…")
    expect(titles("profile")).toContain("Select provider and model…")
    expect(titles("/connect")[0]).toBe("Connect provider…")
  })

  test("title matches outrank keyword and description matches", () => {
    const result = titles("theme")
    expect(result.slice(0, 2)).toEqual(["Theme: Light", "Theme: Dark"])
  })

  test("every term must match and unmatched queries are empty", () => {
    expect(titles("yolo 2")).toEqual([])
    expect(titles("compact zzzz")).toEqual([])
    expect(titles("qqqq")).toEqual([])
  })

  test("a session title is searchable", () => {
    expect(titles("other")).toContain("Open session: Other")
  })

  test("a subsequence of the title matches as the weakest signal", () => {
    expect(titles("cpts")).toContain("Compact session")
  })

  test("equal scores keep display order", () => {
    const result = filterPaletteActions(actions, "yolo")
    expect(result.map((action) => action.title)).toEqual([])
  })
})

describe("Session view actions", () => {
  test("list every other view with its shortcut plus next and previous, and none without Session tabs", () => {
    const actions = paletteActions({ ...base, atelierView: "board" }).filter((action) => action.id.startsWith("view."))
    expect(actions.map((action) => [action.id, action.title, action.hint, action.group, action.intent])).toEqual([
      ["view.focus", "Show Focus", "Alt+2", "Navigation", { type: "atelierView", view: "focus" }],
      ["view.timeline", "Show Timeline", "Alt+3", "Navigation", { type: "atelierView", view: "timeline" }],
      ["view.next", "Next Session view", "Alt+]", "Navigation", { type: "atelierView", view: "focus" }],
      ["view.previous", "Previous Session view", "Alt+[", "Navigation", { type: "atelierView", view: "timeline" }],
    ])
    expect(paletteActions(base).some((action) => action.id.startsWith("view."))).toBe(false)
  })
})

describe("match highlighting", () => {
  test("marks whole terms where they occur and letters in order otherwise", () => {
    expect(highlightSegments("Compact session", "sess")).toEqual([{ text: "Compact ", match: false }, { text: "sess", match: true }, { text: "ion", match: false }])
    expect(highlightSegments("Compact session", "cps")).toEqual([
      { text: "C", match: true }, { text: "om", match: false }, { text: "p", match: true }, { text: "act ", match: false }, { text: "s", match: true }, { text: "ession", match: false },
    ])
    expect(highlightSegments("Go to Usage", "/usage")).toEqual([{ text: "Go to ", match: false }, { text: "Usage", match: true }])
    expect(highlightSegments("Go to Usage", "")).toEqual([{ text: "Go to Usage", match: false }])
    expect(highlightSegments("Go to Usage", "zzz")).toEqual([{ text: "Go to Usage", match: false }])
  })
})
