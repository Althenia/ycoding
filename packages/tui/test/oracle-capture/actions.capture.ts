import { test } from "bun:test"
import { AutonomyFixture } from "../fixture/autonomy"
import { json, sessionSnapshot } from "../fixture/tui-client"
import { renderScreen } from "../screen/harness"
import { encode, fixtures, freezeSpinners, idle, stableRoute, route, sessionID, type Screen } from "./common"

type Step = (screen: Screen) => Promise<void>
type Handler = (url: URL, request: Request) => Promise<Response | undefined> | Response | undefined

const autonomy = AutonomyFixture.autonomyView()
const deferred = AutonomyFixture.autonomyView({ defer: { reviews: true } } as never)

async function capture(name: string, width: number, height: number, steps: Step[], extra?: Handler) {
  const screen = await renderScreen({
    width,
    height,
    kittyKeyboard: true,
    args: { sessionID },
    sessionReady: true,
    settle: (s) => s.captureCharFrame().includes("Message YCoding…") && /defer/.test(s.captureCharFrame()),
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
    await Bun.write(`${fixtures}/actions-${name}-${width}x${height}.panel`, encode(screen, width, height, { x: 0, y: 0, w: width, h: height }))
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
const wait = (ms: number): Step => () => Bun.sleep(ms)
const leader = (name: string): Step[] => [key("x", { ctrl: true }), name === "down" ? async (screen) => screen.input.pressArrow("down") : key(name)]
const failure = (path: string, message: string): Handler => (url, request) =>
  request.method !== "GET" && url.pathname === path ? json({ message }, { status: 409 }) : undefined

test("rename open", () => capture("rename", 110, 50, [key("r", { ctrl: true })]), 40_000)
test("rename open narrow", () => capture("rename", 80, 24, [key("r", { ctrl: true })]), 40_000)
test("rename typed", () => capture("rename-typed", 110, 50, [key("r", { ctrl: true }), type(" two")]), 40_000)
test("rename failed", () =>
  capture("rename-failed", 110, 50, [key("r", { ctrl: true }), type(" two"), key("RETURN")], failure(`/api/session/${sessionID}/rename`, "Title rejected")), 40_000)
test("undo empty", () => capture("undo-empty", 110, 50, [...leader("u"), wait(2500)]), 40_000)
test("undo empty narrow", () => capture("undo-empty", 80, 24, [...leader("u"), wait(2500)]), 40_000)
test("share", () => capture("share", 110, 50, [type("/share"), key("RETURN")]), 40_000)
test("goal dialog", () => capture("goal", 110, 50, [type("/goal"), key("RETURN")]), 40_000)
test("defer", () =>
  capture("defer", 110, 50, [type("/defer"), key("RETURN")], (url, request) =>
    request.method !== "GET" && url.pathname === `/api/session/${sessionID}/autonomy` ? json({ location: { directory: "/tmp/ycoding/palette-keyboard", project: { id: "proj_palette_keyboard", directory: "/tmp/ycoding/palette-keyboard" } }, data: deferred }) : undefined), 40_000)
test("defer failed", () =>
  capture("defer-failed", 110, 50, [type("/defer"), key("RETURN")], failure(`/api/session/${sessionID}/autonomy`, "Autonomy locked")), 40_000)

const forkSession = { title: "Palette keyboard", model: { providerID: "test", id: "test-model" }, projectID: "proj_palette_keyboard", location: { directory: "/tmp/ycoding/palette-keyboard" }, time: { created: 1, updated: 2 } }
const forkMessages = [
  { id: "msg_user_1", type: "user", text: "Plan the rail\nwith sections", time: { created: 1_700_000_000_000, consumed: 1_700_000_000_001 } },
  { id: "msg_asst_1", type: "assistant", agent: "build", model: { providerID: "test", id: "test-model" }, content: [{ type: "text", text: "Done" }], time: { created: 1_700_000_001_000, completed: 1_700_000_002_000 } },
  { id: "msg_user_2", type: "user", text: "Now ship it", time: { created: 1_700_003_600_000, consumed: 1_700_003_600_001 } },
]
const forkRoute: Handler = (url) => url.pathname === `/api/session/${sessionID}/snapshot` ? sessionSnapshot(sessionID, forkMessages, { session: forkSession }) : undefined
test("fork dialog", () => capture("fork", 110, 50, [type("/fork"), key("RETURN")], forkRoute), 40_000)
test("fork dialog narrow", () => capture("fork", 80, 24, [type("/fork"), key("RETURN")], forkRoute), 40_000)
test("fork dialog down", () => capture("fork-down", 110, 50, [type("/fork"), key("RETURN"), async (screen) => screen.input.pressArrow("down")], forkRoute), 40_000)
const forkHeld: Handler = (url, request) =>
  request.method !== "GET" && url.pathname === `/api/session/${sessionID}/fork` ? new Promise<Response>(() => {}) : forkRoute(url, request)
test("fork pending", () => capture("fork-pending", 110, 50, [type("/fork"), key("RETURN"), key("RETURN"), key("RETURN"), freezeSpinners], forkHeld), 40_000)

const arrow = (direction: "up" | "down" | "left" | "right"): Step => async (screen) => screen.input.pressArrow(direction)
test("subagent picker", () => capture("subagents", 110, 50, [arrow("down")]), 40_000)
test("subagent picker narrow", () => capture("subagents", 80, 24, [arrow("down")]), 40_000)
test("subagent picker right", () => capture("subagents-right", 110, 50, [arrow("down"), arrow("right")]), 40_000)
test("subagent picker right twice", () => capture("subagents-right2", 110, 50, [arrow("down"), arrow("right"), arrow("right")]), 40_000)
test("subagent picker leader", () => capture("subagents-leader", 110, 50, [...leader("down")]), 40_000)
test("subagent picker closed", () => capture("subagents-closed", 110, 50, [arrow("down"), key("ESCAPE")]), 40_000)
