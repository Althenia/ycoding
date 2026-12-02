import { test } from "bun:test"
import { mkdir } from "node:fs/promises"
import { json } from "../fixture/tui-client"
import { renderScreen } from "../screen/harness"
import { encode, fixtures, idle, stableRoute, route, sessionID, type Screen } from "./common"

const directory = "/tmp/ycoding/palette-keyboard"
const location = { directory, project: { id: "proj_palette_keyboard", directory } }
const servers = [
  { name: "search", status: { status: "pending" } },
  { name: "browser", status: { status: "connected" } },
  { name: "github", status: { status: "needs_auth" } },
  {
    name: "linear",
    status: {
      status: "failed",
      error:
        "spawn npx ENOENT: the linear-mcp command was not found on PATH while starting the server. Install it with npm install -g linear-mcp and restart the connection.",
    },
  },
  { name: "local-db", status: { status: "disabled" } },
  { name: "registry", status: { status: "needs_client_registration", error: "Server requires a pre-registered client ID" } },
]

type Handler = (url: URL, request: Request) => Promise<Response | undefined> | Response | undefined

async function capture(name: string, width: number, height: number, keys: (screen: Screen) => Promise<void>, list = servers, extra?: Handler) {
  const cwd = process.cwd()
  await mkdir(directory, { recursive: true })
  process.chdir(directory)
  const screen = await renderScreen({
    width,
    height,
    kittyKeyboard: true,
    args: { sessionID },
    sessionReady: true,
    settle: (s) => s.captureCharFrame().includes("Message YCoding…") && /defer/.test(s.captureCharFrame()),
    route: stableRoute(async (url, request) => {
      const handled = await extra?.(url, request)
      if (handled) return handled
      if (url.pathname === "/api/mcp") return json({ location, data: list })
      if (/^\/api\/mcp\/([^/]+\/)?(connect|disconnect)$/.test(url.pathname)) return new Promise<undefined>(() => {})
      return route(url)
    }),
  })
  try {
    await idle(screen)
    await Bun.sleep(100)
    await screen.renderOnce()
    await keys(screen)
    await Bun.sleep(100)
    await screen.renderOnce()
    await Bun.write(`${fixtures}/mcp-${name}-${width}x${height}.panel`, encode(screen, width, height, { x: 0, y: 0, w: width, h: height }))
  } finally {
    await screen.dispose()
    process.chdir(cwd)
  }
}

const steps = (...items: ((screen: Screen) => Promise<void> | void)[]) => async (screen: Screen) => {
  for (const item of items) {
    await item(screen)
    await Bun.sleep(30)
    await screen.renderOnce()
  }
}
const open = [
  (s: Screen) => s.input.pressKey("p", { ctrl: true }),
  (s: Screen) => s.input.typeText("MCP servers"),
  (s: Screen) => s.input.pressKey("RETURN"),
]
const down = (count: number) => Array.from({ length: count }, () => (s: Screen) => s.input.pressArrow("down"))
const enter = (s: Screen) => s.input.pressKey("RETURN")

test("dialog", () => capture("dialog", 110, 50, steps(...open)), 40_000)
test("dialog narrow", () => capture("dialog", 80, 24, steps(...open)), 40_000)
test("dialog authorize", () => capture("authorize", 110, 50, steps(...open, ...down(1))), 40_000)
test("dialog failed", () => capture("failed", 110, 50, steps(...open, ...down(2))), 40_000)
test("dialog error", () => capture("error", 110, 50, steps(...open, ...down(2), enter)), 40_000)
test("dialog error narrow", () => capture("error", 80, 24, steps(...open, ...down(2), enter)), 40_000)
test("dialog error back", () => capture("error-back", 110, 50, steps(...open, ...down(2), enter, (s) => s.input.pressKey("ESCAPE"))), 40_000)
test("dialog toggle", () => capture("toggle", 110, 50, steps(...open, (s) => s.input.pressKey(" "))), 40_000)
test("dialog filter", () => capture("filter", 110, 50, steps(...open, (s) => s.input.typeText("li"))), 40_000)
test("dialog empty", () => capture("empty", 110, 50, steps(...open), []), 40_000)
test("slash", () => capture("slash", 110, 50, steps((s) => s.input.typeText("/mcps"), enter)), 40_000)

const time = { created: 1, expires: 4_102_444_800_000 }
const oauthServers = servers.map((server) => server.name === "github" ? { ...server, integrationID: "mcp-github" } : server)
const github = (status: Record<string, unknown>): Handler => (url, request) => {
  if (url.pathname === "/api/integration")
    return json({ location, data: [{ id: "mcp-github", name: "github", methods: [{ type: "oauth", id: "oauth", label: "Authorize github" }], connections: [] }] })
  if (url.pathname === "/api/integration/mcp-github/connect/oauth")
    return json({ location, data: { attemptID: "con_mcp", url: "https://github.com/login/oauth/authorize?client_id=Iv1.ycoding&state=mcp_state", instructions: "", mode: "auto", time } })
  if (url.pathname === "/api/integration/mcp-github/connect/oauth/con_mcp")
    return request.method === "DELETE" ? new Response(null, { status: 204 }) : json({ location, data: { ...status, time } })
  return undefined
}
test("authorize oauth", () => capture("authorize-oauth", 110, 50, steps(...open, ...down(1), enter), oauthServers, github({ status: "pending" })), 40_000)
test("authorize oauth complete", () => capture("authorize-complete", 110, 50, steps(...open, ...down(1), enter, () => Bun.sleep(300)), oauthServers, github({ status: "complete" })), 40_000)
test("authorize unavailable", () => capture("authorize-unavailable", 110, 50, steps(...open, ...down(1), enter)), 40_000)
