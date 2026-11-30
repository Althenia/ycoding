import { mock, setSystemTime, test } from "bun:test"
import { mkdir } from "node:fs/promises"
import os from "node:os"
import { json } from "../fixture/tui-client"
import { renderScreen } from "../screen/harness"
import { encode, fixtures, frozen, idle, route, stableRoute, sessionID, type Screen } from "./common"

type Step = (screen: Screen) => Promise<void> | void
type Handler = (url: URL, request: Request) => Promise<Response | undefined> | Response | undefined

const directory = "/tmp/ycoding/palette-keyboard"
const location = { directory, project: { id: "proj_palette_keyboard", directory } }

async function capture(
  name: string,
  width: number,
  height: number,
  steps: Step[],
  extra?: Handler,
  keepAwake?: { get: () => Promise<any>; set: (enabled: boolean) => Promise<any> },
) {
  const cwd = process.cwd()
  await mkdir(directory, { recursive: true })
  process.chdir(directory)
  const screen = await renderScreen({
    width,
    height,
    kittyKeyboard: true,
    args: { sessionID },
    sessionReady: true,
    keepAwake,
    settle: (s) => s.captureCharFrame().includes("Message YCoding…") && /defer/.test(s.captureCharFrame()),
    route: stableRoute(async (url, request) => (await extra?.(url, request)) ?? route(url)),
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
    await Bun.write(`${fixtures}/services-${name}-${width}x${height}.panel`, encode(screen, width, height, { x: 0, y: 0, w: width, h: height }))
  } finally {
    await screen.dispose()
    process.chdir(cwd)
  }
}

const key = (name: string): Step => (screen) => screen.input.pressKey(name)
const type = (text: string): Step => (screen) => screen.input.typeText(text)
const arrow = (direction: "up" | "down" | "left" | "right"): Step => (screen) => screen.input.pressArrow(direction)
const slash = (name: string): Step[] => [type(`/${name}`), key("RETURN")]
const wait = (ms: number): Step => () => Bun.sleep(ms)
const until = (text: string): Step => async (screen) => {
  while (!screen.frame().includes(text)) {
    await Bun.sleep(20)
    await screen.renderOnce()
  }
}

const failedMcp: Handler = (url) => {
  if (url.pathname === "/api/mcp")
    return json({ location, data: [
      { name: "browser", status: { status: "connected" } },
      { name: "linear", status: { status: "failed", error: "spawn npx ENOENT" } },
      { name: "github", status: { status: "needs_auth" } },
    ] })
  if (url.pathname === "/api/config/diagnostics")
    return json({ location, data: [{ path: "/home/user/.config/ycoding/ycoding.json", jsonPath: "$.provider", message: "Unknown provider key", reason: "invalid", failClosed: true }] })
  return undefined
}

test("status", () => capture("status", 110, 50, slash("status")), 40_000)
test("status narrow", () => capture("status", 80, 24, slash("status")), 40_000)
test("status attention", () => capture("status-attention", 110, 50, slash("status"), failedMcp), 40_000)
test("status down", () => capture("status-down", 110, 50, [...slash("status"), arrow("down"), arrow("down")]), 40_000)

test("debug", () => {
  setSystemTime(new Date("2026-01-02T03:04:05.678Z"))
  const restore = pinHost()
  return capture("debug", 110, 50, slash("debug")).finally(() => {
    restore()
    setSystemTime(frozen)
  })
}, 40_000)

function pinHost() {
  const platform = Object.getOwnPropertyDescriptor(process, "platform")
  const arch = Object.getOwnPropertyDescriptor(process, "arch")
  const variables = ["TERM", "TERM_PROGRAM", "TERM_PROGRAM_VERSION", "TMUX", "STY"] as const
  const saved = variables.map((name) => [name, process.env[name]] as const)
  mock.module("node:os", () => ({ ...os, default: { ...os, release: () => "6.18.44-fc-v880" }, release: () => "6.18.44-fc-v880" }))
  Object.defineProperty(process, "platform", { value: "linux", configurable: true })
  Object.defineProperty(process, "arch", { value: "x64", configurable: true })
  for (const name of variables) delete process.env[name]
  process.env.TERM = "linux"
  return () => {
    mock.module("node:os", () => ({ ...os, default: os }))
    if (platform) Object.defineProperty(process, "platform", platform)
    if (arch) Object.defineProperty(process, "arch", arch)
    for (const [name, value] of saved) {
      if (value === undefined) delete process.env[name]
      else process.env[name] = value
    }
  }
}

test("settings", () => capture("settings", 110, 50, slash("settings")), 40_000)
test("settings narrow", () => capture("settings", 80, 24, slash("settings")), 40_000)
test("settings filter", () => capture("settings-filter", 110, 50, [...slash("settings"), type("scroll")]), 40_000)
test("settings down", () => capture("settings-down", 110, 50, [...slash("settings"), arrow("down"), arrow("down"), arrow("down")]), 40_000)

const dotsReady: Handler = (url) => url.pathname === "/api/dots"
  ? json({ data: { access: { enabled: true, revision: 2 }, configuration: { ready: true, profile: "work" }, connection: { state: "connected", hostname: "devbox" }, computer: { state: "detached", name: "devbox", readiness: "connected", usableForTasks: false } } })
  : undefined
test("dots", () => capture("dots", 110, 50, slash("dots")), 40_000)
test("dots narrow", () => capture("dots", 80, 24, slash("dots")), 40_000)
test("dots ready", () => capture("dots-ready", 110, 50, slash("dots"), dotsReady), 40_000)
test("dots attach", () => capture("dots-attach", 110, 50, [...slash("dots"), arrow("down"), key("RETURN")], dotsReady), 40_000)

const integrations: Handler = (url) => {
  if (url.pathname === "/api/provider/integrations")
    return json({ location, data: [{ providerID: "openai", integrationID: "openai" }, { providerID: "anthropic", integrationID: "anthropic" }, { providerID: "openrouter", integrationID: "openrouter" }] })
  if (url.pathname === "/api/integration")
    return json({ location, data: [
      { id: "openai", name: "OpenAI", methods: [{ type: "oauth", id: "chatgpt", label: "ChatGPT Plus/Pro" }, { type: "key" }], connections: [] },
      { id: "anthropic", name: "Anthropic", methods: [{ type: "key" }], connections: [{ type: "credential", id: "cred_1", label: "default", active: true, kind: "key", status: "connected" }] },
      { id: "openrouter", name: "OpenRouter", methods: [{ type: "key" }], connections: [] },
    ] })
  return undefined
}
test("connect", () => capture("connect", 110, 50, slash("connect"), integrations), 40_000)
test("connect narrow", () => capture("connect", 80, 24, slash("connect"), integrations), 40_000)
test("connect methods", () => capture("connect-methods", 110, 50, [...slash("connect"), key("RETURN")], integrations), 40_000)
test("connect manage", () => capture("connect-manage", 110, 50, [...slash("connect"), arrow("down"), key("RETURN")], integrations), 40_000)
test("connect profile", () => capture("connect-profile", 110, 50, [...slash("connect"), arrow("down"), arrow("down"), key("RETURN")], integrations), 40_000)
test("connect key", () => capture("connect-key", 110, 50, [...slash("connect"), arrow("down"), arrow("down"), key("RETURN"), key("RETURN"), type("sk-abc")], integrations), 40_000)

const pairFailure: Handler = (url) => url.pathname === "/api/server" ? json({ message: "Server unavailable" }, { status: 500 }) : undefined
const pairPending: Handler = (url) => url.pathname === "/api/server" ? new Promise<undefined>(() => {}) as never : undefined
test("pair failed", () => capture("pair-failed", 110, 50, slash("pair"), pairFailure), 40_000)
test("pair loading", () => capture("pair-loading", 110, 50, slash("pair"), pairPending), 40_000)
const pairServer: Handler = (url) => url.pathname === "/api/server" ? json({ urls: ["http://192.168.1.20:4096", "http://127.0.0.1:4096"] }) : undefined
const reveal: Step = (screen) => {
  const row = screen.lines().findIndex((line) => line.includes("************"))
  return screen.mouse.click(screen.lines()[row].indexOf("************"), row)
}
test("pair", () => capture("pair", 110, 50, slash("pair"), pairServer), 40_000)
test("pair narrow", () => capture("pair", 80, 24, slash("pair"), pairServer), 40_000)
test("pair narrow tall", () => capture("pair", 80, 60, slash("pair"), pairServer), 40_000)
test("pair scrolled", () => capture("pair-scrolled", 80, 24, [...slash("pair"), wait(300), ...Array.from({ length: 5 }, (): Step => (screen) => screen.mouse.scroll(40, 12, "down"))], pairServer), 40_000)
test("pair qr matrices", async () => {
  const { encode } = await import("uqr")
  const inputs = ["0123456789", "HTTP://192.168.1.20:4096", "ycoding", JSON.stringify({ urls: ["https://ycoding.example/π", "http://[::1]:4096"], username: "ycoding", password: "s3cr3t-✓" })]
  const rows = inputs.map((input) => {
    const result = encode(input, { border: 1 })
    return [JSON.stringify(input), result.version, result.maskPattern, result.data.map((row) => row.map((dark) => (dark ? "1" : "0")).join("")).join("/")].join("\t")
  })
  return Bun.write(`${fixtures}/pair-qr-uqr.tsv`, rows.join("\n") + "\n")
})
test("pair revealed", () => capture("pair-revealed", 110, 50, [...slash("pair"), reveal], pairServer), 40_000)

const awake = (status: Record<string, unknown>) => ({ get: async () => ({ state: "off" }), set: async () => status })
test("keep awake on", () => capture("keep-awake-on", 110, 50, [...slash("keep-awake"), wait(200)], undefined, awake({ state: "on", manual: true, lid: "off", display: "off", activity: "on", system: "off" })), 40_000)
test("keep awake unsupported", () => capture("keep-awake-unsupported", 110, 50, [...slash("keep-awake"), wait(200)], undefined, { get: async () => ({ state: "unsupported", message: "Not supported on Linux." }), set: async () => ({ state: "unsupported" }) }), 40_000)

const time = { created: 1, expires: 4_102_444_800_000 }
const authorizeURL = "https://auth.openai.com/oauth/authorize?client_id=app_ycoding&state=state_123"
type Authorization = { attempt?: Record<string, unknown>; status?: Record<string, unknown>; prompts?: unknown[]; commandPending?: boolean; completeError?: string }
const authorization = (input: Authorization = {}): Handler => (url, request) => {
  if (url.pathname === "/api/provider/integrations")
    return json({ location, data: [{ providerID: "openai", integrationID: "openai" }, { providerID: "anthropic", integrationID: "anthropic" }, { providerID: "openrouter", integrationID: "openrouter" }] })
  if (url.pathname === "/api/integration")
    return json({ location, data: [
      { id: "openai", name: "OpenAI", methods: [{ type: "oauth", id: "chatgpt", label: "ChatGPT Plus/Pro", ...(input.prompts ? { prompts: input.prompts } : {}) }, { type: "key" }], connections: [] },
      { id: "anthropic", name: "Anthropic", methods: [{ type: "oauth", id: "claude", label: "Claude Pro/Max" }, { type: "key" }], connections: [{ type: "credential", id: "cred_2", label: "work", active: true, kind: "oauth", status: "connected" }] },
      { id: "openrouter", name: "OpenRouter", methods: [{ type: "command", id: "cli", label: "Sign in with OpenRouter CLI", command: ["openrouter", "login"] }], connections: [] },
    ] })
  if (/^\/api\/integration\/[^/]+\/connect\/oauth$/.test(url.pathname))
    return input.attempt ? json({ location, data: input.attempt }) : new Promise<undefined>(() => {}) as never
  if (/^\/api\/integration\/[^/]+\/connect\/oauth\/[^/]+\/complete$/.test(url.pathname))
    return input.completeError ? json({ _tag: "InvalidRequestError", message: input.completeError }, { status: 400 }) : new Response(null, { status: 204 })
  if (/^\/api\/integration\/[^/]+\/connect\/(oauth|command)\/[^/]+$/.test(url.pathname)) {
    if (request.method === "DELETE") return new Response(null, { status: 204 })
    if (url.pathname.includes("/command/")) return json({ location, data: { status: "pending", message: "Opening https://openrouter.ai/auth in your browser\nWaiting for the CLI to finish signing in", time } })
    return json({ location, data: input.status ?? { status: "pending", time } })
  }
  if (/^\/api\/integration\/[^/]+\/connect\/command$/.test(url.pathname))
    return input.commandPending ? new Promise<undefined>(() => {}) as never : json({ location, data: { attemptID: "con_command", time } })
  return undefined
}
const auto = { attemptID: "con_auto", url: authorizeURL, instructions: "Enter code ABCD-EFGH when prompted", mode: "auto", manualCode: true, time }
const regions = [
  { type: "select", key: "region", message: "Choose a region", options: [{ label: "United States", value: "us", hint: "Default" }, { label: "Europe", value: "eu" }] },
  { type: "text", key: "workspace", message: "Workspace ID", placeholder: "ws_...", when: { key: "region", op: "eq", value: "eu" } },
]
const chatgpt = [...slash("connect"), key("RETURN"), key("RETURN"), key("RETURN")]
test("connect oauth starting", () => capture("connect-oauth-starting", 110, 50, chatgpt, authorization()), 40_000)
test("connect oauth auto", () => capture("connect-oauth-auto", 110, 50, chatgpt, authorization({ attempt: auto })), 40_000)
test("connect oauth auto narrow", () => capture("connect-oauth-auto", 80, 24, chatgpt, authorization({ attempt: auto })), 40_000)
test("connect oauth enter code", () => capture("connect-oauth-enter-code", 110, 50, [...chatgpt, type("e")], authorization({ attempt: auto })), 40_000)
test("connect oauth code sent", () => capture("connect-oauth-code-sent", 110, 50, [...chatgpt, type("e"), type("abc123"), key("RETURN")], authorization({ attempt: auto })), 40_000)
test("connect oauth code", () => capture("connect-oauth-code", 110, 50, chatgpt, authorization({ attempt: { ...auto, attemptID: "con_code", mode: "code", manualCode: undefined, instructions: "Paste the authorization code" } })), 40_000)
test("connect oauth failed", () => capture("connect-oauth-failed", 110, 50, [...chatgpt, wait(300)], authorization({ attempt: auto, status: { status: "failed", message: "Access denied by the provider", time } })), 40_000)
test("connect oauth expired", () => capture("connect-oauth-expired", 110, 50, [...chatgpt, wait(300)], authorization({ attempt: auto, status: { status: "expired", time } })), 40_000)
test("connect oauth cancel", () => capture("connect-oauth-cancel", 110, 50, [...chatgpt, until("Waiting for authorization"), key("ESCAPE")], authorization({ attempt: auto })), 40_000)
test("connect oauth prompt", () => capture("connect-oauth-prompt", 110, 50, chatgpt, authorization({ prompts: regions })), 40_000)
test("connect oauth prompt text", () => capture("connect-oauth-prompt-text", 110, 50, [...chatgpt, arrow("down"), key("RETURN")], authorization({ prompts: regions })), 40_000)
test("connect reconnect", () => capture("connect-reconnect", 110, 50, [...slash("connect"), arrow("down"), key("RETURN"), arrow("down"), arrow("down"), arrow("down"), key("RETURN")], authorization({ attempt: { ...auto, url: "https://claude.ai/oauth/authorize?code=true", instructions: "" } })), 40_000)
test("connect command", () => capture("connect-command", 110, 50, [...slash("connect"), arrow("down"), arrow("down"), key("RETURN"), key("RETURN"), wait(300)], authorization()), 40_000)
test("connect command starting", () => capture("connect-command-starting", 110, 50, [...slash("connect"), arrow("down"), arrow("down"), key("RETURN"), key("RETURN")], authorization({ commandPending: true })), 40_000)
test("connect oauth code error", () => capture("connect-oauth-code-error", 110, 50, [...chatgpt, type("bad"), key("RETURN"), wait(200)], authorization({ attempt: { ...auto, attemptID: "con_code", mode: "code", manualCode: undefined, instructions: "Paste the authorization code" }, completeError: "Invalid authorization code" })), 40_000)
