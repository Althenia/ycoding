import { test } from "bun:test"
import { json, sessionSnapshot } from "../fixture/tui-client"
import { renderScreen } from "../screen/harness"
import { fixtures, idle, stableRoute } from "./common"

const sessionID = "ses_shell_capture"
const shellID = "sh_0f21…"
const directory = "/tmp/ycoding/shell-output"
const location = { directory, project: { id: "proj_shell", directory } }
const model = {
  id: "claude-sonnet-5", modelID: "claude-sonnet-5", providerID: "anthropic", name: "Claude Sonnet 5",
  capabilities: { tools: true, input: ["text"], output: ["text"] }, variants: [{ id: "fast" }], time: { released: 0 }, cost: [],
  status: "active", enabled: true, limit: { context: 200_000, output: 32_000 },
}
const session = {
  id: sessionID, title: "Main chat", projectID: "proj_shell", location: { directory }, agent: "general",
  model: { providerID: "anthropic", id: "claude-sonnet-5" }, cost: 0,
  tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } }, time: { created: 1, updated: 4 },
}
const shell = {
  id: shellID, status: "running", command: "bun test provider", cwd: directory, shell: "bash",
  file: "~/.ycoding/shell/sh_0f21.log", pid: 48_213, metadata: { sessionID }, time: { started: Date.now() - 73_000 },
}
const output = "$ bun test provider\n\n\nbun test v1.3.14\n\npackages/core/test/usage.test.ts:\n\n✓ records cache read counters   [2.11ms]\n\n✓ records cache write counters  [0.94ms]\n\n✗ returns 0 ratio when nothing read  [1.02ms]\n\n    expected: 0   received: undefined\n\n\n\n14 pass · 2 fail · 1 skip\n\n…streaming"
const empty = ["/api/integration", "/api/command", "/api/skill", "/api/reference", "/api/mcp", "/api/permission/request", "/api/form/request"]

const route = (url: URL) => {
  const path = decodeURIComponent(url.pathname)
  if (path === "/api/fs/list") return json({ location, data: [] })
  if (path === "/api/location") return json(location)
  if (path === "/api/session") return json({ data: [session], cursor: {} })
  if (path === `/api/session/${sessionID}`) return json({ data: session })
  if (path === `/api/session/${sessionID}/snapshot`) return sessionSnapshot(sessionID, [], { session })
  if (/^\/api\/session\/[^/]+\/(pending|permission|todo|skills|guardrail\/request)$/.test(path)) return json({ data: [] })
  if (path === `/api/session/${sessionID}/guardrail`) return json({ data: { rootSessionID: sessionID, profile: "standard", customRules: 0, approvals: 0, blocked: 0, counters: [], invalidFiles: [] } })
  if (path === `/api/session/${sessionID}/diagnostics`) return json({ data: null })
  if (path === "/api/vcs/branch") return json({ location, data: { current: "main", default: "main" } })
  if (path === "/api/model") return json({ location, data: [model] })
  if (path === "/api/provider") return json({ location, data: [{ id: "anthropic", name: "Claude" }] })
  if (path === "/api/agent") return json({ location, data: [{ id: "general", name: "General", request: { headers: {}, body: {} }, mode: "primary", hidden: false, permissions: [] }] })
  if (empty.includes(path)) return json({ location, data: [] })
  if (path === "/api/shell") return json({ location, data: [shell] })
  if (path === `/api/shell/${shellID}`) return json({ location, data: shell })
  if (path === `/api/shell/${shellID}/output`) return json({ location, data: { output, cursor: 999, size: 200, truncated: false } })
  if (path === "/api/mcp/resource") return json({ location, data: { resources: [], templates: [] } })
  if (path === "/api/session/active") return json({ data: {} })
  return undefined
}

async function capture(width: number, height: number) {
  process.env.YCODING_ROUTE = JSON.stringify({ type: "shell-output", sessionID, shellID })
  const screen = await renderScreen({
    width,
    height,
    kittyKeyboard: true,
    settle: (s) => s.captureCharFrame().includes("returns 0 ratio when nothing read"),
    route: stableRoute(route, false),
  })
  try {
    await idle(screen)
    await Bun.sleep(200)
    await screen.renderOnce()
    const rows = screen.lines().slice(0, height).map((line) => `|${line.trimEnd()}`)
    await Bun.write(`${fixtures}/shell-output-${width}x${height}.txt`, rows.join("\n") + "\n")
  } finally {
    delete process.env.YCODING_ROUTE
    await screen.dispose()
  }
}

for (const [width, height] of [[189, 69], [220, 69]]) {
  test(`shell output ${width}x${height}`, () => capture(width, height), 40_000)
}
