import { test } from "bun:test"
import { AutonomyFixture } from "../fixture/autonomy"
import { json, sessionSnapshot } from "../fixture/tui-client"
import { renderScreen } from "../screen/harness"
import { encode, fixtures, idle, route, stableRoute, sessionID, type Screen } from "./common"

type Step = (screen: Screen) => Promise<void>
type Handler = (url: URL, request: Request) => Promise<Response | undefined> | Response | undefined

const autonomy = AutonomyFixture.autonomyView()
const directory = "/tmp/ycoding/palette-keyboard"
const location = { directory, project: { id: "proj_palette_keyboard", directory } }

async function capture(name: string, width: number, height: number, steps: Step[], extra?: Handler, prompt = "Message YCoding…", area = { x: 0, y: 0, w: width, h: height }) {
  const screen = await renderScreen({
    width,
    height,
    kittyKeyboard: true,
    args: { sessionID },
    sessionReady: true,
    settle: (s) => s.captureCharFrame().includes(prompt) && /defer/.test(s.captureCharFrame()),
    route: stableRoute(async (url, request) => (await extra?.(url, request)) ?? route(url, autonomy)),
  })
  try {
    await idle(screen)
    await Bun.sleep(200)
    await screen.renderOnce()
    for (const step of steps) {
      await step(screen)
      await Bun.sleep(60)
      await screen.renderOnce()
    }
    await Bun.sleep(200)
    await screen.renderOnce()
    await Bun.write(`${fixtures}/compose-${name}-${width}x${height}.panel`, encode(screen, width, height, area))
  } finally {
    await screen.dispose()
  }
}

const key = (name: string, modifiers?: { ctrl?: boolean }): Step => async (screen) => {
  screen.input.pressKey(name, modifiers)
}
const type = (text: string): Step => async (screen) => {
  await screen.input.typeText(text)
}
const arrow = (direction: "up" | "down" | "left" | "right"): Step => async (screen) => screen.input.pressArrow(direction)
const wait = (ms: number): Step => () => Bun.sleep(ms)

const skills: Handler = (url) =>
  url.pathname === "/api/skill"
    ? json({
        location,
        data: [
          { id: "review", name: "review", description: "Review the current diff\n for bugs", location: `${directory}/.agents/skills/review/SKILL.md`, content: "" },
          { id: "release", name: "release", description: "Prepare a release", location: `${directory}/.agents/skills/release/SKILL.md`, content: "" },
          { id: "notes", name: "notes", description: "Write meeting notes", location: "/home/user/.agents/skills/notes/SKILL.md", content: "" },
        ],
      })
    : undefined
const skillsFailed: Handler = (url) => (url.pathname === "/api/skill" ? json({ message: "Skill catalog unavailable" }, { status: 503 }) : undefined)

test("suggest dialog", () => capture("suggest", 110, 50, [type("/suggest"), key("RETURN"), key("RETURN")]), 40_000)
test("suggest dialog narrow", () => capture("suggest", 80, 24, [type("/suggest"), key("RETURN"), key("RETURN")]), 40_000)
test("suggest toggled", () => capture("suggest-toggled", 110, 50, [type("/suggest"), key("RETURN"), key("RETURN"), key(" "), arrow("down")]), 40_000)
test("prompt dialog", () => capture("prompt", 110, 50, [type("/prompt tidy the rail"), key("RETURN")]), 40_000)
test("prompt dialog narrow", () => capture("prompt", 80, 24, [type("/prompt tidy the rail"), key("RETURN")]), 40_000)
test("prompt dialog moved", () => capture("prompt-moved", 110, 50, [type("/prompt tidy the rail"), key("RETURN"), arrow("down"), arrow("down"), arrow("down"), arrow("down"), key(" ")]), 40_000)
test("prompt empty", () => capture("prompt-empty", 110, 50, [type("/prompt"), key("RETURN"), key("RETURN")]), 40_000)
test("prompt inserted", () => capture("prompt-inserted", 110, 50, [type("/prompt"), key("RETURN")]), 40_000)
test("cd empty", () => capture("cd-empty", 110, 50, [type("/cd"), key("RETURN"), key("RETURN")]), 40_000)
test("skills dialog", () => capture("skills", 110, 50, [type("/skills"), key("RETURN"), wait(300)], skills), 40_000)
test("skills dialog narrow", () => capture("skills", 80, 24, [type("/skills"), key("RETURN"), wait(300)], skills), 40_000)
test("skills dialog failed", () => capture("skills-failed", 110, 50, [type("/skills"), key("RETURN"), wait(300)], skillsFailed), 40_000)
test("skills selected", () => capture("skills-selected", 110, 50, [type("/skills"), key("RETURN"), wait(300), arrow("down"), key("RETURN")], skills), 40_000)

const directories: Handler = (url) => {
  if (url.pathname.endsWith("/project/proj_palette_keyboard/directories"))
    return json([{ directory }, { directory: "/tmp/ycoding/copies/palette-a", strategy: "git_worktree" }])
  if (url.pathname.endsWith("/copy/refresh")) return new Response(null, { status: 204 })
  return undefined
}
test("move dialog", () => capture("move", 110, 50, [type("/move"), key("RETURN"), wait(300)], directories), 40_000)

const task = {
  sessionID: "ses_child_one",
  parentID: sessionID,
  agent: "explore",
  description: "Map the rail",
  state: "completed",
  background: true,
  revision: 1,
  model: { providerID: "test", id: "test-model" },
  time: { created: 1_700_000_000_000, updated: 1_700_000_065_000 },
}
const breakdown = (cost: number, priced: number) => ({
  requests: priced,
  tokens: { input: 10, output: 5, reasoning: 0, cache: { read: 0, write: 0 } },
  cost: { total: cost, known: cost, pricedRequests: priced, unpricedRequests: 0, provenance: "recorded" },
})
const costs: Handler = (url) => {
  if (url.pathname === `/api/session/${sessionID}/subagent`)
    return json({ data: [task], summary: { total: 1, active: 0, running: 0, waiting: 0 }, cursor: {} })
  if (url.pathname === `/api/session/${sessionID}/usage/tasks`)
    return json({
      data: {
        tasks: [{ sessionID: "ses_child_one", status: "settled", attribution: "complete", history: "retained", total: breakdown(0.42, 3), main: breakdown(0.3, 2), children: breakdown(0.12, 1), helpers: [] }],
        total: breakdown(0.42, 3),
        history: "retained",
      },
    })
  return undefined
}
const costsLoading: Handler = (url) => {
  if (url.pathname === `/api/session/${sessionID}/usage/tasks`) return new Promise<Response>(() => {})
  return costs(url, new Request(url))
}
const costArea = { x: 6, y: 13, w: 98, h: 36 }
test("task cost dialog", () => capture("task-cost", 110, 50, [arrow("down"), wait(300), key("c"), wait(300)], costs, undefined, costArea), 40_000)
test("task cost loading", () => capture("task-cost-loading", 110, 50, [arrow("down"), wait(300), key("c")], costsLoading, undefined, costArea), 40_000)

const parentID = "ses_parent_main"
const btwSession = {
  id: sessionID,
  title: "Side question",
  projectID: location.project.id,
  parentID,
  location: { directory },
  agent: "btw",
  model: { providerID: "test", id: "test-model" },
  cost: 0,
  tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
  time: { created: 3, updated: 4 },
}
const parentSession = { ...btwSession, id: parentID, title: "Main work", parentID: undefined, agent: "build", time: { created: 1, updated: 2 } }
const btw: Handler = (url) => {
  if (url.pathname === `/api/session/${sessionID}`) return json({ data: btwSession })
  if (url.pathname === `/api/session/${parentID}`) return json({ data: parentSession })
  if (url.pathname === `/api/session/${sessionID}/snapshot`) return sessionSnapshot(sessionID, [], { session: btwSession })
  if (url.pathname === "/api/session") return json({ data: [parentSession, btwSession], cursor: {} })
  return undefined
}
test("btw send dialog", () => capture("btw-send", 110, 50, [type("/btw-send ship the rail"), key("RETURN"), wait(300)], btw, "Message BTW…", { x: 6, y: 13, w: 98, h: 14 }), 40_000)
test("btw send narrow", () => capture("btw-send", 80, 24, [type("/btw-send ship the rail"), key("RETURN"), wait(300)], btw, "Message BTW…", { x: 0, y: 6, w: 80, h: 15 }), 40_000)
