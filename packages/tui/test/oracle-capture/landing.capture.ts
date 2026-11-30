import { test } from "bun:test"
import { json, sessionSnapshot, type FetchHandler } from "../fixture/tui-client"
import { renderScreen } from "../screen/harness"
import { encode, fixtures, idle, route, sessionID, stableRoute, type Screen } from "./common"

const directory = "/tmp/ycoding/palette-keyboard"
const location = { directory, project: { id: "proj_palette_keyboard", directory } }
const minute = 60_000
const listed = (id: string, title: string, age: number, extra: Record<string, unknown> = {}) => ({
  id,
  title,
  projectID: location.project.id,
  location: { directory },
  agent: "build",
  model: { providerID: "test", id: "test-model" },
  cost: 0,
  tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
  time: { created: Date.now() - age - minute, updated: Date.now() - age },
  ...extra,
})

async function capture(name: string, width: number, height: number, keys: (screen: Screen) => Promise<void>, options: { session?: boolean; extra?: FetchHandler } = {}) {
  const screen = await renderScreen({
    width,
    height,
    kittyKeyboard: true,
    ...(options.session ? { args: { sessionID }, sessionReady: true } : {}),
    settle: (s) => s.captureCharFrame().includes("Message YCoding…") && (options.session ? /defer/.test(s.captureCharFrame()) : s.captureCharFrame().includes("What should we build?")),
    route: stableRoute(async (url, request) => (await options.extra?.(url, request)) ?? route(url), options.session ?? false),
  })
  try {
    await idle(screen)
    await Bun.sleep(200)
    await screen.renderOnce()
    await keys(screen)
    await Bun.sleep(600)
    await screen.renderOnce()
    await Bun.write(`${fixtures}/${name}-${width}x${height}.panel`, encode(screen, width, height, { x: 0, y: 0, w: width, h: height }))
  } finally {
    await screen.dispose()
  }
}

const steps = (...items: ((screen: Screen) => Promise<void> | void)[]) => async (screen: Screen) => {
  for (const item of items) {
    await item(screen)
    await Bun.sleep(40)
    await screen.renderOnce()
  }
}
const leader = (key: string) => [(s: Screen) => s.input.pressKey("x", { ctrl: true }), (s: Screen) => s.input.pressKey(key)]
const send = (text: string) => [(s: Screen) => s.input.typeText(text), (s: Screen) => s.input.pressKey("RETURN")]

const noModels: FetchHandler = (url) => (url.pathname === "/api/model" ? json({ location, data: [] }) : undefined)
test("landing auto", () => capture("landing-auto", 110, 50, steps(...send("/auto"))), 40_000)
test("landing auto wide", () => capture("landing-auto", 140, 40, steps(...send("/auto"))), 40_000)
test("landing yolo", () => capture("landing-yolo", 110, 50, steps(...send("/yolo"), (s) => s.input.pressKey("RETURN"))), 40_000)
test("landing model warning", () => capture("landing-model-warning", 110, 50, steps(...send("hello")), { extra: noModels }), 40_000)

const sessions = [
  listed(sessionID, "Palette keyboard", 5 * minute),
  listed("ses_list_review", "Review the rail layout", 3 * 60 * minute),
  listed("ses_list_yesterday", "Port the usage dashboard", 25 * 60 * minute),
  listed("ses_list_old", "Investigate flaky shell output test", 4 * 24 * 60 * minute),
]
const many: FetchHandler = (url) => {
  if (url.pathname === "/api/session") return json({ data: sessions, cursor: {} })
  if (url.pathname === `/api/session/${sessionID}/snapshot`) return sessionSnapshot(sessionID, [], { session: sessions[0] })
  const match = sessions.find((item) => url.pathname === `/api/session/${item.id}`)
  return match ? json({ data: match }) : undefined
}
test("sessions dialog", () => capture("sessions-dialog", 110, 50, steps(...leader("l")), { session: true, extra: many }), 40_000)
test("sessions dialog home", () => capture("sessions-dialog-home", 110, 50, steps(...leader("l")), { extra: many }), 40_000)
const none: FetchHandler = (url) => (url.pathname === "/api/session" ? json({ data: [], cursor: {} }) : undefined)
test("sessions dialog empty", () => capture("sessions-dialog-empty", 110, 50, steps(...leader("l")), { extra: none }), 40_000)
test("sessions dialog no match", () => capture("sessions-dialog-none", 110, 50, steps(...leader("l"), (s) => s.input.typeText("zzqx")), { extra: many }), 40_000)
