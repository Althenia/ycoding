import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { RemoteProvider } from "../context"
import { createRemoteHttp } from "../http"
import { createRemoteStore } from "../store"
import { SheetView, createBoardExplore } from "./board"
import { boardLayout } from "./board-model"
import type { PromptUnit } from "./prompt-units"

const unit = (attachments: PromptUnit["attachments"]): PromptUnit => ({
  id: "u1", promptID: "u1", prompt: "Review the chart", attachments, messageIDs: ["u1"],
  status: "done", steps: 0, tools: 0, children: [], shells: [], recent: [],
})

function render(attachments: PromptUnit["attachments"]): string {
  const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
  const store = createRemoteStore({ http: createRemoteHttp(), createTransport: () => { throw new Error("Rendering must not connect") } })
  try {
    const canvas = boardLayout({ units: [unit(attachments)], tasks: [], changes: [], gates: [], olderHistory: false })
    const sheet = canvas.groups[0]!.lanes[0]!.sheets[0]!
    const handlers = { now: () => 0, renderGate: () => null, onOpen: () => {}, onOpenSession: () => {}, onOpenTeam: () => {} }
    return renderToString(() => <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}><SheetView sheet={sheet} handlers={handlers} /></RemoteProvider>)
  } finally {
    store.dispose()
    if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
    else Reflect.deleteProperty(globalThis, "window")
  }
}

test("a prompt with a supported image mounts the transcript image boundary and no invented preview", () => {
  const html = render([{ name: "chart.png", mime: "image/png", bytes: 9, digest: "sha256:abc" }])
  expect(html).toContain('class="board-sheet__images"')
  expect(html).toContain("transcript-attachment")
  expect(html).not.toContain("<img")
})

test("a prompt with only a non-image file shows its name and no image group", () => {
  const html = render([{ name: "notes.pdf", mime: "application/pdf", bytes: 9, digest: "sha256:def" }])
  expect(html).not.toContain("board-sheet__images")
  expect(html).toContain("@notes.pdf")
})

test("a prompt with no attachments renders neither", () => {
  const html = render([])
  expect(html).not.toContain("board-sheet__images")
  expect(html).not.toContain("board-sheet__chips")
  expect(html).not.toContain(" #1")
})

test("every terminal attempt, including one before the preview limit, has its own named action", () => {
  const html = renderToString(() => <SheetView sheet={{
    kind: "shell", lane: "artifacts", id: "shell:u", unitID: "u", shells: [
      { id: "one", eventID: "tool:one", messageID: "a", command: "cd 'fixture dir' && bun test fixture-argument", status: "completed", exit: 1 },
      { id: "two", eventID: "tool:two", messageID: "a", command: "custom fixture-argument", status: "completed", exit: 0 },
      { id: "three", eventID: "shell:three", messageID: "three", status: "unknown" },
    ],
  }} handlers={{ now: () => 0, renderGate: () => null, onOpen: () => {}, onOpenSession: () => {}, onOpenTeam: () => {}, onAttempt: () => {} }} />)
  expect(html.match(/data-attempt="[^"]+"/g)).toEqual(['data-attempt="tool:one"', 'data-attempt="tool:two"', 'data-attempt="shell:three"'])
  expect(html).toMatch(/<button[^>]+aria-label="Inspect command 1:[^"]+exit 1/)
  expect(html).toContain("Failed · exit 1")
  expect(html).toContain("Done · exit 0")
  expect(html).toContain("Command unreported")
  expect(html).toContain("Inspect command 1: bun test · Failed")
  expect(html).not.toContain("fixture-argument")
  expect(html).not.toContain("fixture dir")
})

test("selection is additive and reversible without changing the filter", () => {
  const explore = createBoardExplore(() => "source")
  explore.setQuery("compile")
  explore.toggle("prompt:a")
  explore.toggle("agent:b")
  expect([...explore.selected()]).toEqual(["prompt:a", "agent:b"])
  explore.toggle("prompt:a")
  expect([...explore.selected()]).toEqual(["agent:b"])
  explore.clear()
  expect(explore.selected().size).toBe(0)
  expect(explore.query()).toBe("compile")
})
