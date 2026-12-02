import { test } from "bun:test"
import { json, sessionSnapshot, type FetchHandler } from "../fixture/tui-client"
import { renderScreen } from "../screen/harness"
import { encode, fixtures, freezeSpinners, idle, route, sessionID, stableRoute, type Screen } from "./common"

const directory = "/tmp/ycoding/palette-keyboard"
const location = { directory, project: { id: "proj_palette_keyboard", directory } }
const minute = 60_000
const listed = (id: string, title: string, age: number, time: Record<string, number> = {}) => ({
  id,
  title,
  projectID: location.project.id,
  location: { directory },
  agent: "build",
  model: { providerID: "test", id: "test-model" },
  cost: 0,
  tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
  time: { created: Date.now() - age - minute, updated: Date.now() - age, ...time },
})

async function capture(name: string, keys: ((screen: Screen) => Promise<void> | void)[], extra: FetchHandler) {
  const screen = await renderScreen({
    width: 110,
    height: 50,
    kittyKeyboard: true,
    settle: (s) => s.captureCharFrame().includes("Message YCoding…") && s.captureCharFrame().includes("What should we build?"),
    route: stableRoute(async (url, request) => (await extra(url, request)) ?? route(url), false),
  })
  try {
    await idle(screen)
    await Bun.sleep(200)
    await screen.renderOnce()
    for (const key of keys) {
      await key(screen)
      await Bun.sleep(40)
      await screen.renderOnce()
    }
    await Bun.sleep(600)
    await screen.renderOnce()
    await freezeSpinners(screen)
    await Bun.write(`${fixtures}/${name}-110x50.panel`, encode(screen, 110, 50, { x: 0, y: 0, w: 110, h: 50 }))
  } finally {
    await screen.dispose()
  }
}

const leader = (key: string) => [(s: Screen) => s.input.pressKey("x", { ctrl: true }), (s: Screen) => s.input.pressKey(key)]
const ctrl = (key: string) => (s: Screen) => s.input.pressKey(key, { ctrl: true })
const down = (s: Screen) => s.input.pressArrow("down")
const send = (text: string) => [(s: Screen) => s.input.typeText(text), (s: Screen) => s.input.pressKey("RETURN")]

const sessions = [
  listed(sessionID, "Palette keyboard", 5 * minute),
  listed("ses_list_review", "Review the rail layout", 3 * 60 * minute),
  listed("ses_list_yesterday", "Port the usage dashboard", 25 * 60 * minute),
  listed("ses_list_old", "Investigate flaky shell output test", 4 * 24 * 60 * minute),
]
const serve = (list: ReturnType<typeof listed>[], outstanding?: Record<string, string[]>): FetchHandler => (url) => {
  if (url.pathname === "/api/session") return json({ data: list, cursor: {} })
  if (outstanding && url.pathname === "/api/session/outstanding") return json({ data: [], failed: [], lost: [], ...outstanding })
  if (outstanding && url.pathname === "/api/decision") return json({ data: [] })
  const match = list.find((item) => url.pathname === `/api/session/${item.id}`)
  if (match) return json({ data: match })
  if (url.pathname === `/api/session/${sessionID}/snapshot`) return sessionSnapshot(sessionID, [], { session: list[0] })
  return undefined
}
const many = serve(sessions)

test("sessions dialog delete", () => capture("sessions-dialog-delete", [...leader("l"), down, ctrl("d")], many), 40_000)
test("sessions dialog archive", () => capture("sessions-dialog-archive", [...leader("l"), down, ctrl("a")], many), 40_000)
test("sessions dialog rename", () => capture("sessions-dialog-rename", [...leader("l"), down, ctrl("r")], many), 40_000)

const grouped = serve(
  [
    listed(sessionID, "Palette keyboard", 5 * minute),
    listed("ses_list_review", "Review the rail layout", 3 * 60 * minute),
    listed("ses_list_yesterday", "Port the usage dashboard", 25 * 60 * minute, { pinned: 10 }),
    listed("ses_list_old", "Investigate flaky shell output test", 4 * 24 * 60 * minute),
  ],
  { waiting: ["ses_list_review"], running: ["ses_list_old"] },
)
test("sessions dialog groups", () => capture("sessions-dialog-groups", leader("l"), grouped), 40_000)

const quiet: FetchHandler = () => undefined
test("landing yolo confirm", () => capture("landing-yolo-confirm", send("/yolo"), quiet), 40_000)
test("landing yolo cancel", () => capture("landing-yolo-cancel", [...send("/yolo"), (s) => s.input.pressArrow("left")], quiet), 40_000)

const agentless: FetchHandler = (url) => {
  if (url.pathname === "/api/agent") return json({ location, data: [] })
  if (url.pathname === "/api/provider/integrations") return json({ location, data: [{ providerID: "openai", integrationID: "openai" }] })
  if (url.pathname === "/api/integration")
    return json({ location, data: [{ id: "openai", name: "OpenAI", methods: [{ type: "key" }], connections: [] }] })
  return undefined
}
test("landing no agent", () => capture("landing-no-agent", send("hello"), agentless), 40_000)
