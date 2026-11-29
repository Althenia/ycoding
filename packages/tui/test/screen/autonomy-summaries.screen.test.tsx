/** @jsxImportSource @opentui/solid */
import { expect, test } from "bun:test"
import type { SessionAutonomyView } from "@ycoding-ai/client"
import { AutonomyFixture } from "../fixture/autonomy"
import { json, sessionSnapshot } from "../fixture/tui-client"
import { renderScreen } from "./harness"

const sessionID = "ses_autonomy_summaries"
const directory = "/tmp/ycoding/autonomy-summaries"
const location = { directory, project: { id: "proj_summaries", directory } }
const model = { providerID: "openai", id: "gpt-5.6-terra" }
const modelInfo = {
  ...model, modelID: "openai/gpt-5.6-terra", name: "GPT 5.6 Terra",
  capabilities: { tools: true, input: ["text"], output: ["text"] }, variants: [],
  time: { released: 0 }, cost: [], status: "active", enabled: true,
  limit: { context: 200_000, output: 32_000 },
}
const session = {
  id: sessionID,
  title: "Autonomy summaries",
  projectID: "proj_summaries",
  scope: "bound" as const,
  location: { directory },
  agent: "build",
  model,
  cost: 0,
  tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
  time: { created: 1, updated: 1 },
}
const reviewItem = {
  itemID: "rvw_summaries",
  kind: "guardrail",
  reason: "escalated",
  origin: { requestID: "grq_summaries" },
  payload: {
    type: "guardrail",
    action: "shell",
    resources: ["git reset --hard"],
    ruleIDs: ["standard.review.git-destructive"],
    reason: "Destructive Git operation",
    hardReview: true,
    directories: [],
    fingerprint: "c".repeat(64),
    requestID: "grq_summaries",
  },
  sessionID,
  rootSessionID: sessionID,
  sessionTitle: "Autonomy summaries",
  created: 2,
}

function autonomyView(modes: Partial<Pick<SessionAutonomyView, "permissions" | "guardrails" | "answers">> = {}): SessionAutonomyView {
  return AutonomyFixture.autonomyView({ permissions: "auto", guardrails: "auto", answers: "auto", ...modes })
}

function fixture(goal = false) {
  const state = {
    autonomy: goal
      ? { ...autonomyView(), goal: { text: "Ship safely", status: "active" as const, iteration: 1, noProgress: 0, maxNoProgress: 3 } }
      : autonomyView(),
    puts: [] as unknown[],
    prompts: [] as unknown[],
  }
  const route = async (url: URL, request: Request) => {
    if (url.pathname === "/api/autonomyDefaults") return json({ data: { permissions: "manual", guardrails: "manual", answers: "manual" } })
    if (url.pathname === "/api/location") return json(location)
    if (url.pathname === "/api/agent") return json({ location, data: [{ id: "build", name: "Build", mode: "primary", hidden: false, permissions: [], request: { headers: {}, body: {} } }] })
    if (url.pathname === "/api/model") return json({ location, data: [modelInfo] })
    if (url.pathname === "/api/model/default") return json({ location, data: { ...modelInfo, selection: model } })
    if (url.pathname === `/api/session/${sessionID}`) return json({ data: session })
    if (url.pathname === `/api/session/${sessionID}/snapshot`) return sessionSnapshot(sessionID, [], { session })
    if (url.pathname === `/api/session/${sessionID}/review`) return json({ data: [reviewItem] })
    if (url.pathname === `/api/session/${sessionID}/subagent`)
      return json({ data: [], summary: { total: 1, active: 1, running: 0, waiting: 1 }, cursor: {} })
    if (url.pathname === `/api/session/${sessionID}/autonomy`) {
      if (request.method === "PUT") {
        const payload = (await request.json()) as Partial<Pick<SessionAutonomyView, "permissions" | "guardrails" | "answers">>
        state.puts.push(payload)
        state.autonomy = AutonomyFixture.autonomyView({ ...state.autonomy, ...payload }, state.autonomy.effective.inherited ? { inherited: state.autonomy.effective.inherited } : {})
      }
      return json({ location, data: state.autonomy })
    }
    if (url.pathname === `/api/session/${sessionID}/prompt` && request.method === "POST") {
      state.prompts.push(await request.json())
      return new Response(null, { status: 500 })
    }
    if (url.pathname.endsWith("/guardrail"))
      return json({
        data: { rootSessionID: sessionID, profile: "standard", customRules: 0, approvals: 0, blocked: 0, counters: [], invalidFiles: [] },
      })
    if (url.pathname.endsWith("/permission") || url.pathname.endsWith("/todo")) return json({ data: [] })
  }
  return { state, route }
}

async function waitFor(screen: Awaited<ReturnType<typeof renderScreen>>, check: () => boolean, label: string) {
  const deadline = Date.now() + 5000
  while (!check() && Date.now() < deadline) await Bun.sleep(10)
  if (!check()) throw new Error(`Timed out waiting for ${label}:\n${screen.frame()}`)
}

const modeWords = /YOLO|permissions auto|guardrails auto|goal|deferred|answers auto/

const footerPattern = /main\s+subagents 1\s+shells 0\s+.*⌃x ⇧u usage\s+⌃p commands/
const footerRow = (screen: Awaited<ReturnType<typeof renderScreen>>) => screen.lines().filter((line) => line.trim() !== "").at(-1) ?? ""

for (const width of [40, 60, 79, 80, 110, 200]) {
  test(`the footer shows one effective approval chip and preserves controls and composer at ${width} columns`, async () => {
    const { route } = fixture()
    const screen = await renderScreen({
      width,
      height: 24,
      args: { sessionID },
      route,
      settle: "Message YCoding",
      sessionReady: true,
      config: { animations: false },
    })
    try {
      await waitFor(screen, () => /subagents 1|sa1/.test(footerRow(screen)) && /\bAuto\b/.test(footerRow(screen)), "loaded footer")
      const lines = screen.lines()
      const header = lines.find((line) => line.includes("? awaiting input"))!
      if (width >= 60) expect(header).toContain("review 1")
      expect(footerRow(screen)).toMatch(/subagents 1|sa1/)
      expect(footerRow(screen)).toMatch(/shells 0|sh0/)
      if (header) expect(header).not.toMatch(modeWords)
      const footer = footerRow(screen)
      expect(footer.trimEnd().length).toBeLessThanOrEqual(width)
      expect(footer).not.toMatch(/goal|review box/)
      expect(footer).toContain("⌃p")
      if (width >= 160) expect(footer).toMatch(footerPattern)
      expect(screen.frame()).not.toContain("goal off")
      expect(footer.match(/\bAuto\b/g)).toEqual(["Auto"])
      expect(footer).not.toMatch(/Permissions|Guardrails|Answers/)
      expect(lines.filter((line) => /\bAuto\b/.test(line))).toEqual([footer])
      expect(screen.frame()).not.toContain("AUTONOMY")
      await screen.input.typeText("Editable draft")
      await waitFor(screen, () => screen.frame().includes("Editable draft"), "composer draft")
    } finally {
      await screen.dispose()
    }
  }, 30_000)
}

test("the docked sidebar keeps the Review row without an AUTONOMY section", async () => {
  const { route } = fixture()
  const screen = await renderScreen({
    width: 200,
    height: 50,
    args: { sessionID },
    route,
    settle: "? awaiting input",
    config: { animations: false },
  })
  try {
    await waitFor(screen, () => /Review\s+1 waiting/.test(screen.frame()), "Review row")
    expect(screen.frame()).not.toContain("AUTONOMY")
    for (const pattern of [/Approval: Auto/, /Review\s+1 waiting/])
      expect(screen.frame()).toMatch(pattern)
    expect(screen.frame()).not.toMatch(/YOLO\s+(on|off|unknown)/)
    expect(screen.frame()).not.toContain("then yolo")
  } finally {
    await screen.dispose()
  }
}, 30_000)

async function openAutonomous(screen: Awaited<ReturnType<typeof renderScreen>>) {
  const chip = /(?:Approval: )?(?:Always Ask|Auto|YOLO|Mixed)/
  await waitFor(screen, () => chip.test(footerRow(screen)), "approval chip")
  const row = footerRow(screen)
  await screen.mouse.click(row.search(chip), screen.lines().lastIndexOf(row))
  await waitFor(screen, () => screen.frame().includes("Permissions") && screen.frame().includes("1 all Manual") && screen.frame().includes("Default: Manual"), "Autonomous dialog")
}

async function acceptRisk(screen: Awaited<ReturnType<typeof renderScreen>>) {
  await waitFor(screen, () => screen.frame().includes("Accept risk & enable YOLO"), "YOLO risk confirmation")
  screen.input.pressEnter()
}

for (const width of [60, 200]) {
  test(`the approval chip opens a dialog that saves one category per cycle key at ${width} columns`, async () => {
    const { state, route } = fixture()
    const screen = await renderScreen({
      width,
      height: 50,
      args: { sessionID },
      route,
      settle: "Message YCoding",
      config: { animations: false },
    })
    try {
      await openAutonomous(screen)
      screen.input.pressArrow("left")
      await acceptRisk(screen)
      await waitFor(screen, () => screen.lines().some((line) => /Permissions(?:\s+Default: Manual)?\s+YOLO\b/.test(line) && !/Guardrails|Answers/.test(line)), "settled permissions mode")
      screen.input.pressArrow("down")
      screen.input.pressArrow("right")
      await waitFor(screen, () => state.puts.length === 2, "guardrails write")
      expect(state.puts).toEqual([{ permissions: "yolo" }, { guardrails: "manual" }])
      await waitFor(screen, () => /Permissions(?:\s+Default: Manual)?\s+YOLO/.test(screen.frame()) && /Guardrails(?:\s+Default: Manual)?\s+Manual/.test(screen.frame()), "settled rows")
      expect(state.prompts).toEqual([])
      screen.input.pressEscape()
      await waitFor(screen, () => !screen.frame().includes("1 all Manual"), "closed dialog")
      const footer = screen.lines().slice(-5).join("\n")
      expect(footer).toMatch(/\bMixed\b/)
      await openAutonomous(screen)
      expect(screen.frame()).toMatch(/Permissions(?:\s+Default: Manual)?\s+YOLO/)
      expect(screen.frame()).toMatch(/Guardrails(?:\s+Default: Manual)?\s+Manual/)
    } finally {
      await screen.dispose()
    }
  }, 30_000)

  test(`set-all from the dialog is one request at ${width} columns`, async () => {
    const { state, route } = fixture()
    const screen = await renderScreen({
      width,
      height: 50,
      args: { sessionID },
      route,
      settle: "Message YCoding",
      config: { animations: false },
    })
    try {
      await openAutonomous(screen)
      screen.input.pressKey("2")
      await acceptRisk(screen)
      await waitFor(screen, () => state.puts.length === 1, "set-all write")
      expect(state.puts).toEqual([{ permissions: "yolo", guardrails: "yolo", answers: "yolo" }])
    } finally {
      await screen.dispose()
    }
  }, 30_000)
}

test("clicking the approval chip opens the independent categories without writing", async () => {
  const { state, route } = fixture()
  const screen = await renderScreen({ width: 100, height: 50, args: { sessionID }, route, settle: "Message YCoding", config: { animations: false } })
  try {
    await waitFor(screen, () => footerRow(screen).includes("Approval: Auto"), "one approval chip")
    const footer = footerRow(screen)
    await screen.mouse.click(footer.indexOf("Approval: Auto"), screen.lines().lastIndexOf(footer))
    await waitFor(screen, () => screen.frame().includes("1 all Manual"), "Autonomous settings")
    expect(state.puts).toEqual([])
    expect(state.prompts).toEqual([])
  } finally {
    await screen.dispose()
  }
}, 30_000)

test("approval shortcuts send one category update and never admit text or accept YOLO on cancel", async () => {
  const { state, route } = fixture()
  const screen = await renderScreen({ width: 100, height: 50, args: { sessionID }, route, settle: "? awaiting input", config: { animations: false } })
  try {
    const submit = async (command: string) => { await screen.input.typeText(command); screen.input.pressEnter() }
    await submit("/always-ask")
    await waitFor(screen, () => /Always Ask/i.test(footerRow(screen)), "Always Ask chip")
    await submit("/yolo")
    await waitFor(screen, () => screen.frame().includes("Accept risk & enable YOLO"), "YOLO risk warning")
    screen.input.pressKey("ESCAPE")
    await waitFor(screen, () => !screen.frame().includes("Accept risk & enable YOLO"), "risk warning closed")
    expect(state.puts).toEqual([{ permissions: "manual", guardrails: "manual", answers: "manual" }])
    await submit("/auto")
    await waitFor(screen, () => state.puts.length === 2, "Auto write")
    await submit("/yolo")
    await acceptRisk(screen)
    await waitFor(screen, () => state.puts.length === 3, "accepted YOLO write")
    expect(state.puts).toEqual([
      { permissions: "manual", guardrails: "manual", answers: "manual" },
      { permissions: "auto", guardrails: "auto", answers: "auto" },
      { permissions: "yolo", guardrails: "yolo", answers: "yolo" },
    ])
    expect(state.prompts).toEqual([])
  } finally {
    await screen.dispose()
  }
}, 30_000)

test("the retired approval command is absent from the slash menu and does not open settings", async () => {
  const { state, route } = fixture()
  const screen = await renderScreen({ width: 100, height: 50, args: { sessionID }, route, settle: "? awaiting input", config: { animations: false } })
  try {
    await screen.input.typeText("/auto")
    await waitFor(screen, () => screen.lines().some((line) => /\/auto\s+Set approval mode to Auto/.test(line)), "Auto slash suggestion")
    expect(screen.frame()).not.toMatch(/\/autonomous\s+/)
    await screen.input.typeText("nomous")
    await waitFor(screen, () => screen.lines().some((line) => line.trim() === "/autonomous"), "retired slash draft")
    expect(screen.lines().some((line) => /^┃\s*\/autonomous\b/.test(line))).toBe(false)
    await screen.input.typeText(" ")
    await waitFor(screen, () => !screen.frame().includes("/ COMMANDS"), "closed slash menu")
    await screen.input.typeText("manual")
    screen.input.pressEnter()
    await waitFor(screen, () => state.prompts.length === 1, "ordinary unknown slash text")
    expect(state.prompts[0]).toMatchObject({ text: "/autonomous manual" })
    expect(screen.frame()).not.toContain("1 all Manual")
    expect(state.puts).toEqual([])
  } finally {
    await screen.dispose()
  }
}, 30_000)

test("the palette runs approval replacements without advertising the old settings action", async () => {
  const { state, route } = fixture()
  const screen = await renderScreen({ width: 100, height: 50, args: { sessionID }, route, settle: "? awaiting input", config: { animations: false } })
  try {
    const search = async (text: string, row: string) => {
      screen.input.pressKey("p", { ctrl: true })
      await waitFor(screen, () => screen.frame().includes("Commands"), "palette")
      await screen.input.typeText(text)
      await waitFor(screen, () => screen.frame().includes(row), row)
    }
    await search("Autonomous", "Set autonomous goal")
    expect(screen.lines().some((line) => /^\s*Autonomous\s+permissions, guardrails, and answers/.test(line))).toBe(false)
    screen.input.pressKey("ESCAPE")
    await waitFor(screen, () => !screen.frame().includes("Commands"), "closed palette")
    const cases = [["Always Ask", "manual"], ["Auto", "auto"], ["YOLO", "yolo"]] as const
    for (const [index, [label, mode]] of cases.entries()) {
      const title = `Set approval mode to ${label}`
      await search(title, title)
      screen.input.pressEnter()
      if (mode === "yolo") {
        await waitFor(screen, () => screen.frame().includes("Accept risk & enable YOLO"), "palette YOLO confirmation")
        expect(state.puts).toHaveLength(index)
        await acceptRisk(screen)
      }
      await waitFor(screen, () => state.puts.length === index + 1, `${label} write`)
      expect(state.puts[index]).toEqual({ permissions: mode, guardrails: mode, answers: mode })
    }
    expect(state.prompts).toEqual([])
  } finally {
    await screen.dispose()
  }
}, 30_000)

test("the sidebar toggle command preserves the Review row without an AUTONOMY section", async () => {
  const { route } = fixture()
  const screen = await renderScreen({
    width: 110,
    height: 50,
    args: { sessionID },
    route,
    settle: "? awaiting input",
    config: { animations: false },
  })
  try {
    expect(screen.frame()).not.toContain("AUTONOMY")
    screen.input.pressKey("p", { ctrl: true })
    await waitFor(screen, () => screen.frame().includes("Commands"), "palette")
    await screen.input.typeText("sidebar")
    await waitFor(screen, () => screen.frame().includes("Show sidebar"), "sidebar command")
    screen.input.pressEnter()
    await waitFor(screen, () => /Review\s+1 waiting/.test(screen.frame()), "overlay Review row")
    expect(screen.frame()).not.toContain("AUTONOMY")
    expect(screen.frame()).toMatch(/Review\s+1 waiting/)
    expect(footerRow(screen)).toMatch(/\bAuto\b/)
    expect(screen.frame()).not.toMatch(/YOLO\s+(on|off|unknown)/)
  } finally {
    await screen.dispose()
  }
}, 30_000)

test("a deferred Session shows an explicit footer marker without replacing effective modes", async () => {
  const { state, route } = fixture()
  state.autonomy = {
    ...state.autonomy,
    defer: {},
    effective: { ...autonomyView().effective, deferred: true },
  }
  const screen = await renderScreen({
    width: 60,
    height: 50,
    args: { sessionID },
    route,
    settle: "review 1",
    config: { animations: false },
  })
  try {
    expect(screen.frame()).toContain("deferred")
    expect(footerRow(screen)).toMatch(/deferred|d\*/)
    expect(footerRow(screen)).toMatch(/\bAuto\b/)
    expect(footerRow(screen)).toContain("⌃p")
  } finally {
    await screen.dispose()
  }
}, 30_000)

test("an active goal shows in the docked GOAL section and nowhere in the header or footer", async () => {
  const { route } = fixture(true)
  const screen = await renderScreen({
    width: 200,
    height: 50,
    args: { sessionID },
    route,
    settle: "? awaiting input",
    config: { animations: false },
  })
  try {
    await waitFor(screen, () => /GOAL\s+active/.test(screen.frame()), "GOAL section")
    const lines = screen.lines()
    expect(lines.find((line) => line.includes("? awaiting input"))).not.toMatch(/goal/)
    expect(lines.find((line) => line.includes("commands"))).not.toMatch(/goal/)
  } finally {
    await screen.dispose()
  }
}, 30_000)

test("an inherited effective mode stays concise in the footer with its source in the dialog", async () => {
  const { state, route } = fixture()
  state.autonomy = AutonomyFixture.autonomyView(
    { permissions: "manual", guardrails: "manual", answers: "manual" },
    { guardrails: "yolo", inherited: { guardrails: "ses_root" } },
  )
  const screen = await renderScreen({ width: 200, height: 50, args: { sessionID }, route, settle: "? awaiting input", config: { animations: false } })
  try {
    await waitFor(screen, () => /Mixed/.test(footerRow(screen)), "effective guardrails indicator")
    expect(footerRow(screen)).toMatch(/Mixed/)
    expect(footerRow(screen)).not.toContain("inherited")
    expect(footerRow(screen)).not.toContain("Permissions Manual")
    expect(screen.frame()).not.toContain("Guardrails Manual")
    await openAutonomous(screen)
    expect(screen.lines().find((line) => line.includes("Guardrails") && line.includes("YOLO · inherited"))).toBeDefined()
    expect(screen.frame()).toContain("Inherited from ses_root")
  } finally {
    await screen.dispose()
  }
}, 30_000)

for (const read of ["pending", "failed", "malformed"] as const) {
  test(`a ${read} autonomy read keeps the footer approval chip unknown`, async () => {
    const backend = fixture()
    const gate = Promise.withResolvers<Response>()
    const screen = await renderScreen({
      width: 60, height: 24, args: { sessionID }, settle: "Message YCoding", config: { animations: false },
      route: (url, request) => {
        if (url.pathname.endsWith("/autonomy")) {
          if (read === "pending") return gate.promise
          if (read === "failed") return new Response("unavailable", { status: 500 })
          return json({ data: { ...backend.state.autonomy, effective: {} } })
        }
        return backend.route(url, request)
      },
    })
    try {
      const footer = screen.lines().slice(-6).join("\n")
      expect(footer).toContain("Unknown")
      expect(footer).not.toMatch(/Manual|deferred/)
    } finally {
      gate.resolve(json({ data: backend.state.autonomy }))
      await screen.dispose()
    }
  }, 30_000)
}

test("disconnect retains footer modes and reconnect reloads effective modes and deferral", async () => {
  const backend = fixture()
  const reconnect = Promise.withResolvers<void>()
  let holdEvents = false
  const screen = await renderScreen({
    width: 60, height: 24, args: { sessionID }, settle: "Message YCoding", config: { animations: false },
    route: async (url, request) => {
      if (url.pathname === "/api/event" && holdEvents) {
        await reconnect.promise
        return screen.events.connect()
      }
      return backend.route(url, request)
    },
  })
  try {
    await waitFor(screen, () => /\bAuto\b/.test(footerRow(screen)), "loaded footer")
    await screen.waitForEventStream()
    holdEvents = true
    screen.events.disconnect()
    await waitFor(screen, () => screen.frame().includes("Reconnecting"), "disconnected footer")
    expect(footerRow(screen)).toMatch(/\bAuto\b/)
    backend.state.autonomy = AutonomyFixture.autonomyView(
      {},
      { answers: "yolo", deferred: true, inherited: { answers: "ses_root" } },
    )
    holdEvents = false
    reconnect.resolve()
    await waitFor(screen, () => /\bMixed\b/.test(footerRow(screen)), "reconnected footer")
    const footer = screen.lines().slice(-6).join("\n")
    expect(footer).toMatch(/deferred|d\*/)
    expect(footer).not.toContain("review box")
  } finally {
    reconnect.resolve()
    await screen.dispose()
  }
}, 30_000)

test("a failed refresh retains loaded footer modes and the Autonomous dialog", async () => {
  const backend = fixture()
  backend.state.autonomy = AutonomyFixture.autonomyView(
    {},
    { permissions: "auto", deferred: true, inherited: { permissions: "ses_parent" } },
  )
  let failRead = false
  let failedReads = 0
  const screen = await renderScreen({
    width: 60, height: 24, args: { sessionID }, settle: "Message YCoding", config: { animations: false },
    route: (url, request) => {
      if (url.pathname.endsWith("/wait")) return new Response(null, { status: 204 })
      if (url.pathname.endsWith("/autonomy") && failRead) {
        failedReads++
        return new Response("unavailable", { status: 500 })
      }
      return backend.route(url, request)
    },
  })
  try {
    await waitFor(screen, () => /\bMixed\b/.test(footerRow(screen)), "loaded effective mode")
    expect(footerRow(screen)).toMatch(/deferred|d\*/)
    await screen.waitForEventStream()
    failRead = true
    screen.events.emit({
      id: "evt_autonomy_refresh_failure", created: 20, type: "session.execution.succeeded",
      durable: { aggregateID: sessionID, seq: 1, version: 1 }, location: { directory }, data: { sessionID },
    })
    await waitFor(screen, () => failedReads > 0, "failed refresh")
    const footer = screen.lines().slice(-6).join("\n")
    expect(footer).toMatch(/\bMixed\b/)
    expect(footer).toMatch(/deferred|d\*/)
    expect(screen.frame()).not.toContain("item waiting for your review")
    await openAutonomous(screen)
    expect(screen.frame()).toContain("Auto · inherited")
    expect(backend.state.puts).toEqual([])
    screen.input.pressKey("ESCAPE")
    await waitFor(screen, () => !screen.frame().includes("Autonomous"), "closed unknown modes dialog")
    backend.state.autonomy = AutonomyFixture.autonomyView({ answers: "auto" })
    failRead = false
    screen.events.emit({
      id: "evt_autonomy_refresh_recovered", created: 21, type: "session.execution.succeeded",
      durable: { aggregateID: sessionID, seq: 2, version: 1 }, location: { directory }, data: { sessionID },
    })
    await waitFor(screen, () => /\bMixed\b/.test(footerRow(screen)), "recovered current modes")
    const recovered = screen.lines().slice(-6).join("\n")
    expect(recovered).not.toMatch(/unknown|deferred|inherited/)
    expect(backend.state.puts).toEqual([])
  } finally {
    await screen.dispose()
  }
}, 30_000)

test("saved category modes reload into a newly mounted Session footer", async () => {
  const backend = fixture()
  const options = { width: 80, height: 24, args: { sessionID }, route: backend.route, settle: "Message YCoding", config: { animations: false } }
  const first = await renderScreen(options)
  try {
    await openAutonomous(first)
    first.input.pressKey("2")
    await acceptRisk(first)
    await waitFor(first, () => /Permissions(?:\s+Default: Manual)?\s+YOLO/.test(first.frame()), "saved modes")
    expect(backend.state.puts).toEqual([{ permissions: "yolo", guardrails: "yolo", answers: "yolo" }])
  } finally {
    await first.dispose()
  }
  const reloaded = await renderScreen(options)
  try {
    await waitFor(reloaded, () => /\bYOLO\b/.test(footerRow(reloaded)), "reloaded modes")
    const footer = reloaded.lines().slice(-5).join("\n")
    expect(footer).toMatch(/\bYOLO\b/)
    expect(backend.state.puts).toHaveLength(1)
  } finally {
    await reloaded.dispose()
  }
}, 30_000)
