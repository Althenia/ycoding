import { describe, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { parseStylesheet } from "../../styles/css-rules"
import { SwimlaneGraph } from "./timeline"
import type { Swimlanes } from "./timeline-model"

const render = (lanes: Swimlanes, selectedKey?: string) =>
  renderToString(() => (
    <SwimlaneGraph
      lanes={lanes}
      selectedKey={selectedKey}
      onOpen={() => {}}
      renderGate={() => <div class="gate-stub">Decision</div>}
      renderAttachments={() => <div />}
    />
  ))

const readCss = async () =>
  parseStylesheet("timeline.css", await Bun.file(new URL("./timeline.css", import.meta.url)).text())

describe("SwimlaneGraph rendering and activity parity", () => {
  test("a failed child lane terminates vertically at its cap without curving back as a merge", () => {
    const html = render({
      running: false,
      nodes: [
        { id: "prompt:u1", unitID: "u1", kind: "prompt", column: 0, label: "Start", state: "done", at: 0 },
        { id: "fork:c1", unitID: "u1", kind: "fork", column: 0, label: "Delegated to worker", state: "failed", at: 1000, sessionID: "c1" },
        { id: "merge:c1", unitID: "u1", kind: "merge", column: 0, label: "worker failed", state: "failed", at: 2000, sessionID: "c1" },
      ],
      lanes: [
        { id: "root", column: 0, label: "Agent", state: "done", from: 0, to: 2, merged: false },
        { id: "fork:c1", column: 1, label: "Delegated to worker", state: "failed", from: 1, to: 2, merged: true },
      ],
    })
    const failedGroup = html.match(/<g class="swimlanes__lane" data-lane="child" data-state="failed">[\s\S]*?<\/g>/)?.[0] ?? ""
    expect(failedGroup).toContain('class="swimlanes__cap"')
    const curves = failedGroup.match(/ C /g) ?? []
    expect(curves.length).toBe(1)
    expect(failedGroup).toContain('y="158.5"')
  })

  test("a completed child lane keeps its fork and merge curves back to root", () => {
    const html = render({
      running: false,
      nodes: [
        { id: "prompt:u1", unitID: "u1", kind: "prompt", column: 0, label: "Start", state: "done", at: 0 },
        { id: "fork:c1", unitID: "u1", kind: "fork", column: 0, label: "Delegated to worker", state: "done", at: 1000, sessionID: "c1" },
        { id: "merge:c1", unitID: "u1", kind: "merge", column: 0, label: "worker returned", state: "done", at: 2000, sessionID: "c1" },
      ],
      lanes: [
        { id: "root", column: 0, label: "Agent", state: "done", from: 0, to: 2, merged: false },
        { id: "fork:c1", column: 1, label: "Delegated to worker", state: "done", from: 1, to: 2, merged: true },
      ],
    })
    const doneGroup = html.match(/<g class="swimlanes__lane" data-lane="child" data-state="done">[\s\S]*?<\/g>/)?.[0] ?? ""
    const curves = doneGroup.match(/ C /g) ?? []
    expect(curves.length).toBe(2)
    expect(doneGroup).not.toContain('class="swimlanes__cap"')
  })

  test("an empty lanes list renders a finite SVG width instead of NaN", () => {
    const html = render({
      running: false,
      nodes: [],
      lanes: [],
    })
    expect(html).not.toContain("NaN")
    expect(html).not.toContain("Infinity")
  })

  test("keyboard handler supports Home and End alongside ArrowUp and ArrowDown", async () => {
    const source = await Bun.file(new URL("./timeline.tsx", import.meta.url)).text()
    expect(source).toContain('"Home"')
    expect(source).toContain('"End"')
  })
})

describe("timeline.css selection, state and split-view contracts", () => {
  test("selected event card exposes a distinct accent edge, background and forced-colors fallback", async () => {
    const sheet = await readCss()
    const selected = sheet.rules.find(rule => rule.header === '.swimlanes__card[aria-pressed="true"]')
    expect(selected?.declarations["border-inline-start"]).toBe("3px solid var(--yc-accent-graphic)")
    expect(selected?.declarations.background).toContain("var(--yc-accent-graphic)")
    const forced = sheet.rules.filter(
      rule => rule.conditions.includes("@media (forced-colors: active)") && rule.header.includes('[aria-pressed="true"]'),
    )
    expect(forced.length).toBeGreaterThan(0)
  })

  test("waiting and interrupted lanes, nodes and cards map to distinct semantic tokens", async () => {
    const sheet = await readCss()
    expect(sheet.rules.some(rule => rule.header.includes('[data-lane="child"][data-state="interrupted"]') && rule.declarations.stroke !== undefined)).toBe(true)
    expect(sheet.rules.some(rule => rule.header.includes('.swimlanes__node[data-state="waiting"]') && (rule.declarations.stroke === "var(--yc-warning-graphic)" || rule.declarations.fill === "var(--yc-warning-graphic)"))).toBe(true)
    expect(sheet.rules.some(rule => rule.header.includes('.swimlanes__node[data-state="interrupted"]') && rule.declarations.stroke === "var(--yc-ink-secondary)")).toBe(true)
    expect(sheet.rules.some(rule => rule.header === '.swimlanes__card[data-state="waiting"]' && rule.declarations["border-inline-start"] === "3px solid var(--yc-warning-graphic)")).toBe(true)
    expect(sheet.rules.some(rule => rule.header === '.swimlanes__card[data-state="interrupted"]' && rule.declarations["border-inline-start"] === "3px solid var(--yc-ink-secondary)")).toBe(true)
  })

  test("split view reserves bottom room for the running lane tip and animates live panel entry", async () => {
    const sheet = await readCss()
    const split = sheet.rules.find(rule => rule.header === ".timeline-view__body--split > .swimlanes")
    expect(split?.declarations.padding).not.toBe("0")
    expect(sheet.rules.some(rule => rule.header.includes(".timeline-view[data-entering]") && rule.header.includes(".timeline-view__live"))).toBe(true)
    expect(sheet.rules.every(rule => rule.declarations.cursor === undefined)).toBe(true)
  })
})

test("Timeline fits its live result beside history on the tablet desk and stacks inside a narrow pane", async () => {
  const sheet = await readCss()
  const stack = sheet.rules.find(rule => rule.header === ".timeline-view__body--split" && rule.declarations["grid-template-columns"] === "minmax(0, 1fr)")
  expect(stack?.conditions).toContain("@container timeline (max-width: 46rem)")
  expect(sheet.rules.find(rule => rule.header === ".timeline-view")?.declarations.container).toBe("timeline / inline-size")
})
