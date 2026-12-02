import path from "node:path"
import { setSystemTime } from "bun:test"
import type { Renderable } from "@opentui/core"
import { SpinnerRenderable } from "opentui-spinner"
import { json, sessionSnapshot, type FetchHandler } from "../fixture/tui-client"
import { AutonomyFixture } from "../fixture/autonomy"
import type { renderScreen } from "../screen/harness"
import parsers from "../../src/parsers-config"

export const frozen = new Date(1_800_000_000_000)
setSystemTime(frozen)

const queries = parsers.parsers.flatMap((parser) => Object.values<string[] | undefined>(parser.queries))
for (const list of queries.filter((list) => list !== undefined)) {
  list.forEach((url, index) => {
    list[index] = url.replace(/^https:\/\/github\.com\/([^/]+\/[^/]+)\/raw\//, "https://raw.githubusercontent.com/$1/")
  })
}

export const fixtures = path.resolve(import.meta.dir, "../../../../rust/crates/tui/tests/fixtures")
export const sessionID = "ses_palette_keyboard"
const directory = "/tmp/ycoding/palette-keyboard"
const location = { directory, project: { id: "proj_palette_keyboard", directory } }
const session = {
  id: sessionID,
  title: "Palette keyboard",
  projectID: location.project.id,
  location: { directory },
  agent: "build",
  model: { providerID: "test", id: "test-model" },
  cost: 0,
  tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
  time: { created: 1, updated: 2 },
}
const model = {
  id: "test-model", modelID: "test-model", providerID: "test", name: "Test Model", family: "",
  capabilities: { tools: true, input: ["text"], output: ["text"] }, variants: [], time: { released: 0 }, cost: [],
  status: "active", enabled: true, limit: { context: 100_000, output: 10_000 },
}
export const route = (url: URL, autonomy?: ReturnType<typeof AutonomyFixture.autonomyView>) => {
  if (autonomy && url.pathname === `/api/session/${sessionID}/autonomy`) return json({ location, data: autonomy })
  if (url.pathname === "/api/location") return json(location)
  if (url.pathname === "/api/session") return json({ data: [session], cursor: {} })
  if (url.pathname === `/api/session/${sessionID}`) return json({ data: session })
  if (url.pathname === `/api/session/${sessionID}/snapshot`) return sessionSnapshot(sessionID, [], { session })
  if (url.pathname === `/api/session/${sessionID}/subagent`) return json({ data: [], summary: { total: 0, active: 0, running: 0, waiting: 0 }, cursor: {} })
  if (/^\/api\/session\/[^/]+\/(pending|permission|form|todo|skills|guardrail\/request)$/.test(url.pathname)) return json({ data: [] })
  if (url.pathname === "/api/model") return json({ location, data: [model] })
  if (url.pathname === "/api/provider") return json({ location, data: [{ id: "test", name: "Test" }] })
  if (url.pathname === "/api/agent") return json({ location, data: [{ id: "build", name: "Build", request: { headers: {}, body: {} }, mode: "primary", hidden: false, permissions: [] }] })
  return undefined
}

const network = { last: 0 }

export function stableRoute(handler: FetchHandler, hold = true): FetchHandler {
  const mounted = Promise.withResolvers<void>()
  return async (url, request) => {
    network.last = performance.now()
    if (url.pathname === `/api/session/${sessionID}/snapshot`) mounted.resolve()
    if (hold && (url.pathname === "/api/session" || url.pathname === `/api/session/${sessionID}`)) await mounted.promise
    return handler(url, request)
  }
}

export async function idle(screen: Screen) {
  while (performance.now() - network.last < 300) {
    await Bun.sleep(50)
    await screen.renderOnce()
  }
}

export type Screen = Awaited<ReturnType<typeof renderScreen>>

export async function freezeSpinners(screen: Screen) {
  const spinners = (node: Renderable): SpinnerRenderable[] => [
    ...(node instanceof SpinnerRenderable ? [node] : []),
    ...node.getChildren().flatMap(spinners),
  ]
  spinners(screen.renderer.root).forEach((spinner) => {
    const frames = spinner.frames
    spinner.autoplay = false
    spinner.frames = frames.slice(1)
    spinner.frames = frames
  })
  await screen.renderOnce()
}

export function geometry(width: number, height: number) {
  if (width < 100) return { x: 0, y: 0, w: width, h: height }
  const h = Math.min(34, height)
  return { x: Math.ceil((width - 98) / 2), y: Math.ceil((height - h) / 2), w: 98, h }
}

export const hex = (color: number[]) => color.slice(0, 3).map((v) => v.toString(16).padStart(2, "0")).join("")

export function encode(screen: Screen, width: number, height: number, area = geometry(width, height)) {
  const { x, y, w, h } = area
  const out = [`panel ${x} ${y} ${w} ${h}`]
  const lines = screen.spans().lines
  for (let row = y; row < y + h; row++) {
    const cells: { ch: string; fg: number[]; bg: number[]; bold: boolean }[] = []
    for (const span of lines[row].spans) {
      for (const ch of span.text) cells.push({ ch, fg: span.fg.toInts(), bg: span.bg.toInts(), bold: (span.attributes & 1) === 1 })
    }
    const panel = cells.slice(x, x + w)
    out.push(`|${panel.map((cell) => cell.ch).join("").trimEnd()}`)
    const runs: [string, number][] = []
    for (const cell of panel) {
      const blank = cell.ch === " "
      const key = `${blank ? "-" : hex(cell.fg)}/${hex(cell.bg)}${cell.bold && !blank ? "b" : ""}`
      const last = runs.at(-1)
      if (last && last[0] === key) last[1]++
      else runs.push([key, 1])
    }
    out.push(`~${runs.map(([key, n]) => `${n}:${key}`).join(" ")}`)
  }
  return out.join("\n") + "\n"
}

