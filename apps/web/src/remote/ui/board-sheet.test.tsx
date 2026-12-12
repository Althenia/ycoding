import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { RemoteProvider } from "../context"
import { createRemoteHttp } from "../http"
import { createRemoteStore } from "../store"
import { SheetView } from "./board"
import { boardLayout } from "./board-model"
import type { PromptUnit } from "./prompt-units"

const unit = (attachments: PromptUnit["attachments"]): PromptUnit => ({
  id: "u1", promptID: "u1", prompt: "Review the chart", attachments, messageIDs: ["u1"],
  status: "done", steps: 0, tools: 0, hidden: 0, children: [], shells: [], recent: [],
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
