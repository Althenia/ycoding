import { test } from "bun:test"
import { json } from "../fixture/tui-client"
import { renderScreen } from "../screen/harness"
import { encode, fixtures, idle, stableRoute, route, sessionID, type Screen } from "./common"

const directory = "/tmp/ycoding/palette-keyboard"
const location = { directory, project: { id: "proj_palette_keyboard", directory } }
const agent = (id: string, name: string, extra: Record<string, unknown> = {}) => ({ id, name, request: { headers: {}, body: {} }, mode: "primary", hidden: false, permissions: [], ...extra })
const agents = [
  agent("build", "Build"),
  agent("plan", "Plan", { description: "Read-only planning agent" }),
  agent("review", "Review", { description: "Reviews the current diff" }),
  agent("helper", "Helper", { mode: "subagent" }),
  agent("secret", "Secret", { hidden: true }),
]

async function capture(name: string, width: number, height: number, keys: (screen: Screen) => Promise<void>) {
  const screen = await renderScreen({
    width,
    height,
    kittyKeyboard: true,
    args: { sessionID },
    sessionReady: true,
    settle: (s) => s.captureCharFrame().includes("Message YCoding…") && /defer/.test(s.captureCharFrame()),
    route: stableRoute((url) => (url.pathname === "/api/agent" ? json({ location, data: agents }) : route(url))),
  })
  try {
    await idle(screen)
    await Bun.sleep(100)
    await screen.renderOnce()
    await keys(screen)
    await Bun.sleep(100)
    await screen.renderOnce()
    await Bun.write(`${fixtures}/agents-${name}-${width}x${height}.panel`, encode(screen, width, height, { x: 0, y: 0, w: width, h: height }))
  } finally {
    await screen.dispose()
  }
}

const steps = (...items: ((screen: Screen) => Promise<void> | void)[]) => async (screen: Screen) => {
  for (const item of items) {
    await item(screen)
    await Bun.sleep(30)
    await screen.renderOnce()
  }
}
const leader = (key: string) => [(s: Screen) => s.input.pressKey("x", { ctrl: true }), (s: Screen) => s.input.pressKey(key)]

test("dialog", () => capture("dialog", 110, 50, steps(...leader("a"))), 40_000)
test("dialog narrow", () => capture("dialog", 80, 24, steps(...leader("a"))), 40_000)
test("dialog down", () => capture("dialog-down", 110, 50, steps(...leader("a"), (s) => s.input.pressArrow("down"))), 40_000)
test("dialog select", () => capture("selected", 110, 50, steps(...leader("a"), (s) => s.input.pressArrow("down"), (s) => s.input.pressKey("RETURN"))), 40_000)
test("dialog filter", () => capture("filter", 110, 50, steps(...leader("a"), (s) => s.input.typeText("rev"))), 40_000)
test("tab cycle", () => capture("tab", 110, 50, steps((s) => s.input.pressKey("TAB"))), 40_000)
test("tab cycle twice", () => capture("tab2", 110, 50, steps((s) => s.input.pressKey("TAB"), (s) => s.input.pressKey("TAB"))), 40_000)
test("palette", () => capture("palette", 110, 50, steps((s) => s.input.pressKey("p", { ctrl: true }), (s) => s.input.typeText("agent"))), 40_000)
