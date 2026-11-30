import { test } from "bun:test"
import { AutonomyFixture } from "../fixture/autonomy"
import { json, type FetchHandler } from "../fixture/tui-client"
import { renderScreen } from "../screen/harness"
import { encode, fixtures, idle, stableRoute, route, sessionID } from "./common"

async function capture(name: string, width: number, height: number, autonomy = AutonomyFixture.autonomyView(), keys?: (screen: Awaited<ReturnType<typeof renderScreen>>) => Promise<void>, extra?: FetchHandler) {
  const screen = await renderScreen({
    width,
    height,
    kittyKeyboard: true,
    args: { sessionID },
    sessionReady: true,
    settle: (s) => s.captureCharFrame().includes("Message YCoding…") && /defer|deferred/.test(s.captureCharFrame()),
    route: stableRoute(async (url, request) => (await extra?.(url, request)) ?? route(url, autonomy)),
  })
  try {
    await idle(screen)
    await Bun.sleep(200)
    await screen.renderOnce()
    if (keys) {
      await keys(screen)
      await Bun.sleep(100)
      await screen.renderOnce()
    }
    await Bun.write(`${fixtures}/screen-${name}-${width}x${height}.panel`, encode(screen, width, height, { x: 0, y: 0, w: width, h: height }))
  } finally {
    await screen.dispose()
  }
}

for (const [width, height] of [[189, 69], [220, 69], [150, 40], [140, 40], [130, 40], [125, 40], [120, 40], [110, 50], [100, 30], [80, 24]]) {
  test(`session empty ${width}x${height}`, () => capture("session-empty", width, height), 40_000)
}
const mode = (value: "manual" | "auto" | "yolo") => AutonomyFixture.autonomyView({ permissions: value, guardrails: value, answers: value })
test("session auto", () => capture("session-auto", 110, 50, mode("auto")), 40_000)
test("session yolo", () => capture("session-yolo", 110, 50, mode("yolo")), 40_000)
test("session mixed", () => capture("session-mixed", 110, 50, AutonomyFixture.autonomyView({ permissions: "yolo" })), 40_000)
test("session deferred", () => capture("session-deferred", 110, 50, AutonomyFixture.autonomyView({ defer: { reviews: true } } as never)), 40_000)
test("session deferred narrow", () => capture("session-deferred", 80, 24, AutonomyFixture.autonomyView({ defer: { reviews: true } } as never)), 40_000)
const toggle = async (screen: Awaited<ReturnType<typeof renderScreen>>) => {
  screen.input.pressKey("x", { ctrl: true })
  await screen.renderOnce()
  screen.input.pressKey("b")
  await screen.renderOnce()
}
test("sidebar overlay", () => capture("session-sidebar", 110, 50, undefined, toggle), 40_000)
test("sidebar hidden", () => capture("session-sidebar", 140, 40, undefined, toggle), 40_000)
const goal = { ...AutonomyFixture.activeGoal("Ship the native rail"), phase: "rework", rework: 2, reworkOpen: [{ unit: "tui", reason: "rail drift" }] }
test("session goal", () => capture("session-goal", 140, 40, AutonomyFixture.autonomyView({ goal } as never)), 40_000)
const click = (x: number, y: number) => async (screen: Awaited<ReturnType<typeof renderScreen>>) => {
  await screen.mouse.click(x, y)
  await screen.renderOnce()
}
test("session goal expanded", () => capture("session-goal-open", 140, 40, AutonomyFixture.autonomyView({ goal } as never), click(104, 10)), 40_000)
test("session collapsed", () => capture("session-collapsed", 140, 40, undefined, click(104, 4)), 40_000)
const leader = async (screen: Awaited<ReturnType<typeof renderScreen>>) => {
  screen.input.pressKey("x", { ctrl: true })
  await screen.renderOnce()
}
test("leader pending", () => capture("session-leader", 140, 40, undefined, leader), 40_000)
const location = { directory: "/tmp/ycoding/palette-keyboard", project: { id: "proj_palette_keyboard", directory: "/tmp/ycoding/palette-keyboard" } }
const todos = [
  { content: "Verify baseline", status: "completed", priority: "high" },
  { content: "Port the MCP servers dialog and the rail sections to the native renderer", status: "in_progress", priority: "high" },
  { content: "Capture oracle fixtures", status: "pending", priority: "medium" },
  { content: "Drop the legacy path", status: "cancelled", priority: "low" },
]
const servers = [
  { name: "browser", status: { status: "connected" } },
  { name: "linear", status: { status: "failed", error: "spawn npx ENOENT" } },
  { name: "github", status: { status: "needs_auth" } },
  { name: "a-very-long-model-context-protocol-server-name", status: { status: "needs_client_registration", error: "Server requires a pre-registered client ID" } },
]
const sections = (list = todos): FetchHandler => (url) => {
  if (url.pathname === `/api/session/${sessionID}/todo`) return json({ data: list })
  if (url.pathname === "/api/mcp") return json({ location, data: servers })
  return undefined
}
const header = (title: string) => async (screen: Awaited<ReturnType<typeof renderScreen>>) => {
  const row = screen.lines().findIndex((line) => new RegExp(`[+−] +${title}`).test(line))
  await screen.mouse.click(screen.renderer.width - 10, row)
  await screen.renderOnce()
}
test("rail sections", () => capture("rail", 140, 40, undefined, undefined, sections()), 40_000)
test("rail sections full", () => capture("rail", 189, 69, undefined, undefined, sections()), 40_000)
test("rail sections overlay", () => capture("rail", 110, 50, undefined, toggle, sections()), 40_000)
test("rail mcp expanded", () => capture("rail-mcp", 140, 40, undefined, async (screen) => { await header("TODO LIST")(screen); await header("MCP")(screen) }, sections()), 40_000)
test("rail todo collapsed", () => capture("rail-todo", 140, 40, undefined, header("TODO LIST"), sections()), 40_000)
test("rail todo done", () => capture("rail-done", 140, 40, undefined, undefined, sections(todos.map((todo) => ({ ...todo, status: "completed" })))), 40_000)
test("rail mcp expanded full", () => capture("rail-mcp", 189, 69, undefined, header("MCP"), sections()), 40_000)
test("rail overflow", () => capture("rail-overflow", 140, 24, undefined, header("MCP"), sections()), 40_000)
