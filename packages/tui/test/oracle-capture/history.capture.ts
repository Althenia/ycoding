import { test } from "bun:test"
import { getTreeSitterClient } from "@opentui/core"
import { json, sessionSnapshot } from "../fixture/tui-client"
import { renderScreen } from "../screen/harness"
import { encode, fixtures, hex, idle, route, stableRoute, sessionID, type Screen } from "./common"

type Step = (screen: Screen) => Promise<void>
type Handler = (url: URL, request: Request) => Promise<Response | undefined> | Response | undefined

const directory = "/tmp/ycoding/palette-keyboard"
const location = { directory, project: { id: "proj_palette_keyboard", directory } }
const baseModel = {
  id: "test-model", modelID: "test-model", providerID: "test", name: "Test Model", family: "",
  capabilities: { tools: true, input: ["text"], output: ["text"] }, variants: [], time: { released: 0 }, cost: [],
  status: "active", enabled: true, limit: { context: 100_000, output: 10_000 },
}
const messages = [
  { id: "msg_user_1", type: "user", text: "Plan the rail\nwith sections", time: { created: 1_700_000_000_000, consumed: 1_700_000_000_001 } },
  { id: "msg_asst_1", type: "assistant", agent: "build", model: { providerID: "test", id: "test-model" }, content: [{ type: "text", text: "Done" }], time: { created: 1_700_000_001_000, completed: 1_700_000_002_000 } },
  { id: "msg_user_2", type: "user", text: "Now ship it", time: { created: 1_700_003_600_000, consumed: 1_700_003_600_001 } },
]
const session = (extra: Record<string, unknown> = {}) => ({ title: "Palette keyboard", model: { providerID: "test", id: "test-model" }, projectID: "proj_palette_keyboard", location: { directory }, time: { created: 1, updated: 2 }, ...extra })
const snapshot = (extra: Record<string, unknown> = {}): Handler => (url) =>
  url.pathname === `/api/session/${sessionID}/snapshot` ? sessionSnapshot(sessionID, messages, { session: session(extra) }) : undefined
const record = (extra: Record<string, unknown>): Handler => (url) => {
  const data = { id: sessionID, agent: "build", cost: 0, tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } }, ...session(extra) }
  if (url.pathname === "/api/session") return json({ data: [data], cursor: {} })
  if (url.pathname === `/api/session/${sessionID}`) return json({ data })
  return undefined
}
const models = (model: Record<string, unknown>): Handler => (url) =>
  url.pathname === "/api/model" ? json({ location, data: [{ ...baseModel, ...model }] }) : undefined
const all = (...handlers: Handler[]): Handler => async (url, request) => {
  for (const handler of handlers) {
    const result = await handler(url, request)
    if (result) return result
  }
  return undefined
}

async function capture(name: string, width: number, height: number, steps: Step[], extra?: Handler) {
  const screen = await renderScreen({
    width,
    height,
    kittyKeyboard: true,
    args: { sessionID },
    sessionReady: true,
    clipboard: { write: async () => {} },
    settle: (s) => s.captureCharFrame().includes("Message YCoding…"),
    route: stableRoute(async (url, request) => (await extra?.(url, request)) ?? (await snapshot()(url, request)) ?? route(url)),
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
    await Bun.write(`${fixtures}/history-${name}-${width}x${height}.panel`, encode(screen, width, height, { x: 0, y: 0, w: width, h: height }))
  } finally {
    await screen.dispose()
  }
}

const key = (name: string, modifiers?: { ctrl?: boolean; shift?: boolean }): Step => async (screen) => {
  screen.input.pressKey(name, modifiers)
}
const type = (text: string): Step => async (screen) => {
  await screen.input.typeText(text)
}
const arrow = (direction: "up" | "down" | "left" | "right"): Step => async (screen) => screen.input.pressArrow(direction)
const slash = (name: string): Step[] => [type(`/${name}`), key("RETURN")]

for (const [width, height] of [[110, 50], [80, 24]]) {
  test(`timeline ${width}x${height}`, () => capture("timeline", width, height, slash("timeline")), 40_000)
  test(`export ${width}x${height}`, () => capture("export", width, height, slash("export")), 40_000)
  test(`themes ${width}x${height}`, () => capture("themes", width, height, slash("themes")), 40_000)
  test(`variants ${width}x${height}`, () =>
    capture("variants", width, height, slash("variants"), all(models({ variants: [{ id: "low" }, { id: "high" }] }), snapshot(), record({}))), 40_000)
}
test("timeline down", () => capture("timeline-down", 110, 50, [...slash("timeline"), arrow("down")]), 40_000)
test("timeline message", () => capture("timeline-message", 110, 50, [...slash("timeline"), key("RETURN")]), 40_000)
test("timeline filter", () => capture("timeline-filter", 110, 50, [...slash("timeline"), type("ship")]), 40_000)
test("export tab", () => capture("export-tab", 110, 50, [...slash("export"), key("TAB")]), 40_000)
test("export json", () => capture("export-json", 110, 50, [...slash("export"), key("TAB"), key("RETURN")]), 40_000)
test("export json debug", () => capture("export-debug", 110, 50, [...slash("export"), key("TAB"), key("RETURN"), key("TAB"), key("RETURN")]), 40_000)
test("export thinking", () => capture("export-thinking", 110, 50, [...slash("export"), key("TAB"), key("TAB"), key("RETURN")]), 40_000)
test("export button", () => capture("export-button", 110, 50, [...slash("export"), key("TAB"), key("TAB"), key("TAB"), key("TAB")]), 40_000)
test("copy", () => capture("copy", 110, 50, slash("copy"), (url) => url.pathname === `/api/session/${sessionID}/message` ? json({ data: messages }) : undefined), 40_000)
test("themes down", () => capture("themes-down", 110, 50, [...slash("themes"), arrow("down")]), 40_000)
test("themes filter", () => capture("themes-filter", 110, 50, [...slash("themes"), type("one")]), 40_000)
test("variants none", () => capture("variants-none", 110, 50, slash("variants")), 40_000)
const current = { model: { providerID: "test", id: "test-model", variant: "high" } }
test("variants current", () =>
  capture("variants-current", 110, 50, slash("variants"), all(models({ variants: [{ id: "low" }, { id: "high" }] }), snapshot(current), record(current))), 40_000)
test("daybreak unavailable", () => capture("daybreak-none", 110, 50, slash("daybreak")), 40_000)
test("daybreak bad argument", () => capture("daybreak-bad", 110, 50, [type("/daybreak green"), key("RETURN")]), 40_000)

const diff = [
  { file: "src/app.ts", patch: "diff --git a/src/app.ts b/src/app.ts\n--- a/src/app.ts\n+++ b/src/app.ts\n@@ -1,3 +1,3 @@\n // start\n-const b = 1\n+const b = 2\n // end\n", additions: 1, deletions: 1, status: "modified" },
  { file: "README.md", patch: "diff --git a/README.md b/README.md\nnew file mode 100644\n--- /dev/null\n+++ b/README.md\n@@ -0,0 +1,2 @@\n+# Title\n+Body\n", additions: 2, deletions: 0, status: "added" },
]
const vcs = (data: unknown, status = 200): Handler => (url) =>
  url.pathname === "/api/vcs/diff" ? (status === 200 ? json({ location, data }) : json({ message: "boom" }, { status })) : undefined
const preloadDiffSyntax = (...filetypes: string[]): Step => async () => {
  const client = getTreeSitterClient()
  await client.initialize()
  // Parser downloads can take longer than painting the mounted diff.
  await Promise.all(filetypes.map(async (filetype) => {
    if (!(await client.preloadParser(filetype))) throw new Error(`Diff parser unavailable: ${filetype}`)
  }))
}
const waitForDiffSyntax = (...tokens: [text: string, color: string][]): Step => async (screen) => {
  const deadline = performance.now() + 15_000
  for (;;) {
    const spans = screen.spans().lines.flatMap((line) => line.spans)
    if (tokens.every(([text, color]) => spans.some((span) =>
      span.text.includes(text) && hex(span.fg.toInts()) === color
    ))) return
    if (performance.now() > deadline) throw new Error(`Diff syntax did not settle for: ${tokens.map(([text]) => text).join(", ")}`)
    await Bun.sleep(100)
    await screen.renderOnce()
  }
}
for (const [width, height] of [[110, 50], [80, 24]]) {
  test(`diff ${width}x${height}`, () => capture("diff", width, height, [...slash("diff"), waitForDiffSyntax(["const", "9d7cd8"])], vcs(diff)), 40_000)
}
const languages = [
  { file: "src/cache.rs", patch: "--- a/src/cache.rs\n+++ b/src/cache.rs\n@@ -1,3 +1,3 @@\n pub fn warm(map: &mut Vec<u32>) -> bool {\n-    map.is_empty()\n+    map.len() > 0 // warm\n }\n", additions: 1, deletions: 1, status: "modified" },
  { file: "tools/load.py", patch: "--- a/tools/load.py\n+++ b/tools/load.py\n@@ -1,2 +1,2 @@\n def load(path):\n-    return None\n+    return open(path).read()\n", additions: 1, deletions: 1, status: "modified" },
  { file: "tools/config.json", patch: "--- a/tools/config.json\n+++ b/tools/config.json\n@@ -1,1 +1,1 @@\n-{\"warm\": false}\n+{\"warm\": true, \"count\": 2}\n", additions: 1, deletions: 1, status: "modified" },
  { file: "run.sh", patch: "--- a/run.sh\n+++ b/run.sh\n@@ -1,1 +1,1 @@\n-echo \"cold\"\n+echo \"warm $HOME\"\n", additions: 1, deletions: 1, status: "modified" },
]
test("diff languages", () => capture("diff-languages", 110, 50, [
  preloadDiffSyntax("rust", "python", "json"),
  ...slash("diff"),
  waitForDiffSyntax(["pub", "9d7cd8"], ["def", "9d7cd8"], ['"count"', "e06c75"]),
], vcs(languages)), 60_000)
test("diff empty", () => capture("diff-empty", 110, 50, slash("diff"), vcs([])), 40_000)
test("diff error", () => capture("diff-error", 110, 50, slash("diff"), vcs([], 500)), 40_000)
