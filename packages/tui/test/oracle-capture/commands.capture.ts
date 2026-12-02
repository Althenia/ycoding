import { test } from "bun:test"
import { mkdtemp, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import path from "node:path"
import { json, sessionSnapshot } from "../fixture/tui-client"
import { renderScreen } from "../screen/harness"
import { encode, fixtures, idle, route, stableRoute, sessionID, type Screen } from "./common"

const model = { providerID: "test", id: "test-model" }
const session = { title: "Palette keyboard", model, projectID: "proj_palette_keyboard", location: { directory: "/tmp/ycoding/palette-keyboard" }, time: { created: 1, updated: 2 } }

const long = Array.from({ length: 6 }, (_, index) => [
  { id: `msg_user_${index}`, type: "user", text: `Question ${index + 1}`, time: { created: index * 10_000 + 1, consumed: index * 10_000 + 2 } },
  {
    id: `msg_assistant_${index}`, type: "assistant", agent: "build", model,
    content: [{ type: "text", text: Array.from({ length: 4 }, (_, line) => `Answer ${index + 1} line ${line + 1}`).join("\n\n") }],
    finish: "stop", time: { created: index * 10_000 + 2_000, completed: index * 10_000 + 4_000 },
  },
]).flat()

type Step = (screen: Screen) => Promise<void>

async function capture(name: string, width: number, height: number, steps: Step[], options: { config?: Record<string, unknown>; state?: string; settle?: string; route?: (url: URL) => Response | undefined } = {}) {
  const screen = await renderScreen({
    width,
    height,
    kittyKeyboard: true,
    args: { sessionID },
    sessionReady: true,
    config: options.config,
    state: options.state,
    settle: (s) => s.captureCharFrame().includes(options.settle ?? "Answer 6 line 4"),
    clipboard: { write: async () => {} },
    route: stableRoute((url) => options.route?.(url) ?? (url.pathname === `/api/session/${sessionID}/snapshot` ? sessionSnapshot(sessionID, long, { session }) : route(url))),
  })
  try {
    await idle(screen)
    await Bun.sleep(200)
    await screen.renderOnce()
    for (const step of steps) {
      await step(screen)
      await Bun.sleep(80)
      await screen.renderOnce()
    }
    await Bun.sleep(300)
    await screen.renderOnce()
    await Bun.write(`${fixtures}/commands-${name}-${width}x${height}.panel`, encode(screen, width, height, { x: 0, y: 0, w: width, h: height }))
  } finally {
    await screen.dispose()
  }
}

const palette = (title: string): Step[] => [
  async (screen) => screen.input.pressKey("p", { ctrl: true }),
  async (screen) => screen.input.typeText(title),
  async (screen) => screen.input.pressKey("RETURN"),
]
const type = (text: string): Step => async (screen) => screen.input.typeText(text)

for (const [width, height] of [[110, 50], [80, 24]]) {
  test(`last user ${width}x${height}`, () => capture("last-user", width, height, palette("Jump to last user message")), 40_000)
  test(`first message ${width}x${height}`, () => capture("first", width, height, palette("First message")), 40_000)
  test(`last message ${width}x${height}`, () => capture("last", width, height, [...palette("First message"), ...palette("Last message")]), 40_000)
  test(`scrollbar ${width}x${height}`, () => capture("scrollbar", width, height, [], { config: { session: { scrollbar: true } } }), 40_000)
}
test("scrollbar first", () => capture("scrollbar-first", 110, 50, palette("First message"), { config: { session: { scrollbar: true } } }), 40_000)

async function stashed(name: string, width: number, height: number, steps: Step[]) {
  const state = await mkdtemp(path.join(tmpdir(), "ycoding-stash-"))
  const now = Date.now()
  const entries = [
    { prompt: { text: "Refactor the cache layer", pasted: [] }, timestamp: now - 3 * 3_600_000 },
    { prompt: { text: "Write release notes\nfor the native client\nand the docs", pasted: [] }, timestamp: now - 5 * 60_000 },
    { prompt: { text: "Check the usage page", pasted: [] }, timestamp: now - 10_000 },
  ]
  await writeFile(path.join(state, "prompt-stash.jsonl"), entries.map((entry) => JSON.stringify(entry)).join("\n") + "\n")
  try {
    await capture(name, width, height, steps, { state })
  } finally {
    await rm(state, { recursive: true, force: true })
  }
}

for (const [width, height] of [[110, 50], [80, 24]]) {
  test(`stash list ${width}x${height}`, () => stashed("stash-list", width, height, palette("Stash list")), 40_000)
}
test("stash list down", () => stashed("stash-list-down", 110, 50, [...palette("Stash list"), async (screen) => screen.input.pressArrow("down")]), 40_000)
test("stash delete arm", () => stashed("stash-delete", 110, 50, [...palette("Stash list"), async (screen) => screen.input.pressKey("d", { ctrl: true })]), 40_000)
test("stash selected", () => stashed("stash-selected", 110, 50, [...palette("Stash list"), async (screen) => screen.input.pressArrow("down"), async (screen) => screen.input.pressKey("RETURN")]), 40_000)
test("stash pop", () => stashed("stash-pop", 110, 50, palette("Stash pop")), 40_000)
test("stash prompt", () => stashed("stash-prompt", 110, 50, [type("draft to keep"), ...palette("Stash prompt")]), 40_000)

const find: Step[] = [async (screen) => screen.input.pressKey("g", { ctrl: true, shift: true })]
const key = (name: string, modifiers: { ctrl?: boolean; shift?: boolean } = {}): Step => async (screen) => screen.input.pressKey(name, modifiers)

for (const [width, height] of [[110, 50], [80, 24]]) {
  test(`find ${width}x${height}`, () => capture("find", width, height, find), 40_000)
  test(`find query ${width}x${height}`, () => capture("find-query", width, height, [...find, type("answer 2")]), 40_000)
}
test("find next", () => capture("find-next", 110, 50, [...find, type("answer 2"), key("RETURN")]), 40_000)
test("find previous", () => capture("find-previous", 110, 50, [...find, type("answer 2"), async (screen) => screen.input.pressArrow("up")]), 40_000)
test("find none", () => capture("find-none", 110, 50, [...find, type("zzqx")]), 40_000)
test("find close", () => capture("find-close", 110, 50, [...find, type("answer 2"), key("ESCAPE")]), 40_000)
test("copy last", () => capture("copy-last", 110, 50, palette("Copy last assistant message")), 40_000)
test("refresh providers", () => capture("refresh-providers", 110, 50, palette("Refresh models and providers"), { route: (url) => url.pathname === "/api/provider/refresh" ? json({ data: null }) : undefined }), 40_000)

const skills = [
  { id: "review", name: "review", activatedBy: "tool", activationMessageID: "msg_assistant_1", content: "Review the change.", conflicts: [], declarations: { skills: [], instructions: [] }, state: "active" },
  { id: "deploy", name: "deploy", activatedBy: "reference", activationMessageID: "msg_user_2", content: "Deploy.", conflicts: [{ type: "instruction", id: "deploy", name: "deploy" }], declarations: { skills: [], instructions: [] }, state: "active" },
  { id: "notes", name: "notes", activatedBy: "tool", activationMessageID: "msg_assistant_0", content: "", conflicts: [], declarations: { skills: [], instructions: [] }, state: "inactive", inactiveReason: "compacted" },
]
const skilled = (url: URL) => url.pathname === `/api/session/${sessionID}/skills` ? json({ data: skills }) : undefined
for (const [width, height] of [[110, 50], [80, 24]]) {
  test(`skills ${width}x${height}`, () => capture("skills", width, height, palette("Session skills"), { route: skilled }), 40_000)
}
test("skills empty", () => capture("skills-empty", 110, 50, palette("Session skills")), 40_000)
test("skills down", () => capture("skills-down", 110, 50, [...palette("Session skills"), async (screen) => screen.input.pressArrow("down")], { route: skilled }), 40_000)
test("skills filter", () => capture("skills-filter", 110, 50, [...palette("Session skills"), type("dep")], { route: skilled }), 40_000)
test("skills detail", () => capture("skills-detail", 110, 50, [...palette("Session skills"), key("RETURN")], { route: skilled }), 40_000)
test("skills detail expanded", () => capture("skills-detail-open", 110, 50, [
  ...palette("Session skills"),
  key("RETURN"),
  async (screen) => {
    const label = "+ Skill content"
    const row = screen.lines().findIndex((line) => line.includes(label))
    if (row < 0) throw new Error("Missing skill disclosure")
    await screen.mouse.click(screen.lines()[row]!.indexOf(label), row)
    await screen.renderOnce()
    if (!screen.lines().some((line) => line.includes("- Skill content"))) {
      throw new Error("Skill content did not expand")
    }
  },
], { route: skilled }), 40_000)
