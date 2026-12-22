import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { RemoteProvider } from "../context"
import { createRemoteHttp } from "../http"
import { createRemoteStore } from "../store"
import { SheetView, createBoardExplore, initialCanvasPlacement, visibleCanvasAnchor } from "./board"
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
  expect(html).toContain("Command not recorded")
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

test("Board exploration distinguishes reused attempts by message even in overview", () => {
  const html = renderToString(() => <SheetView detail="overview" sheet={{
    kind: "shell", lane: "artifacts", id: "shell:u", unitID: "u",
    shells: ["first", "retry"].map(messageID => ({ id: "same", eventID: "tool:same", messageID, command: "bun test", status: "running" })),
  }} handlers={{ now: () => 0, renderGate: () => null, onOpen: () => {}, onOpenSession: () => {}, onOpenTeam: () => {}, onAttempt: () => {} }} />)
  expect(html.match(/data-attempt-message="[^"]+"/g)).toEqual(['data-attempt-message="first"', 'data-attempt-message="retry"'])
  expect(html.match(/data-attempt="tool:same"/g)).toHaveLength(2)
})

test("Board exploration changes the file preview budget without dropping totals or selection", () => {
  const explore = createBoardExplore(() => "source")
  explore.toggle("diff:u")
  const renderDiff = (detail: "overview" | "standard" | "detail") => renderToString(() => <SheetView explore={explore} detail={detail} sheet={{
    kind: "diff", lane: "artifacts", id: "diff:u", unitID: "u", additions: 6, deletions: 0,
    files: Array.from({ length: 6 }, (_, index) => ({ path: `src/file${index}.ts`, additions: 1, deletions: 0 })),
  }} handlers={{ now: () => 0, renderGate: () => null, onOpen: () => {}, onOpenSession: () => {}, onOpenTeam: () => {} }} />)
  const previews = [renderDiff("overview"), renderDiff("standard"), renderDiff("detail")]
  expect(previews.map(html => html.match(/src\/file/g)?.length)).toEqual([1, 3, 6])
  for (const html of previews) {
    expect(html).toContain("6 files")
    expect(html).toContain('aria-pressed="true"')
    expect(html).toContain("Selected. Space toggles selection.")
  }
})

test("clearing a changed filter restores the unfiltered Board anchor and both selections", () => {
  const explore = createBoardExplore(() => "source")
  const before = { id: "u2", left: 90, offset: -24 }
  explore.remember(before)
  explore.toggle("prompt:u2")
  explore.setQuery("failed")
  explore.toggle("shell:u1")
  const filtered = { id: "u1", left: 0, offset: 12 }
  explore.remember(filtered)
  expect(explore.position()).toEqual(filtered)
  explore.setQuery("no matches")
  explore.remember(undefined)
  expect(explore.position()).toBeUndefined()
  explore.setQuery(" ")
  expect(explore.position()).toEqual(before)
  expect([...explore.selected()]).toEqual(["prompt:u2", "shell:u1"])
})

test("initialCanvasPlacement resets populated Board entry to top without overriding saved position, search, anchor, or latest reveal", () => {
  expect(initialCanvasPlacement({ savedTop: undefined, autoReveal: false, hasAnchor: false, hasQuery: false })).toEqual({ scrollTop: 0, pinned: false })
  expect(initialCanvasPlacement({ savedTop: 420, autoReveal: false, hasAnchor: false, hasQuery: false })).toEqual({ scrollTop: 420, pinned: false })
  expect(initialCanvasPlacement({ savedTop: undefined, autoReveal: false, hasAnchor: false, hasQuery: true })).toEqual({ pinned: false })
  expect(initialCanvasPlacement({ savedTop: undefined, autoReveal: false, hasAnchor: true, hasQuery: false })).toEqual({ pinned: false })
  expect(initialCanvasPlacement({ savedTop: undefined, autoReveal: true, hasAnchor: false, hasQuery: false })).toEqual({ pinned: true })
})

test("visibleCanvasAnchor skips all layout reads at initial top and short-circuits on the first visible group", () => {
  const belowFold = [{ id: "u1", top: 960, bottom: 1320 }]
  const trackReads = <T,>(read: (item: T) => { readonly id: string; readonly top: number; readonly bottom: number }) => {
    let count = 0
    return {
      count: () => count,
      read: (item: T) => {
        count += 1
        return read(item)
      },
    }
  }

  const atTop = trackReads<{ readonly id: string; readonly top: number; readonly bottom: number }>((group) => group)
  expect(visibleCanvasAnchor({ autoReveal: false, scrollTop: 0, viewportTop: 105, viewportBottom: 936, scrollLeft: 0, groups: [{ id: "u1", top: 820, bottom: 1180 }, { id: "u2", top: 1200, bottom: 1500 }], read: atTop.read })).toBeUndefined()
  expect(atTop.count()).toBe(0)

  const offscreen = trackReads<{ readonly id: string; readonly top: number; readonly bottom: number }>((group) => group)
  expect(visibleCanvasAnchor({ autoReveal: false, scrollTop: 250, viewportTop: 105, viewportBottom: 936, scrollLeft: 0, groups: belowFold, read: offscreen.read })).toBeUndefined()
  expect(offscreen.count()).toBe(1)

  const scrolledGroups = [
    { id: "u1", top: -220, bottom: 80 },
    { id: "u2", top: 117, bottom: 520 },
    { id: "u3", top: 540, bottom: 860 },
    { id: "u4", top: 900, bottom: 1200 },
  ]
  const scrolled = trackReads<{ readonly id: string; readonly top: number; readonly bottom: number }>((group) => group)
  expect(visibleCanvasAnchor({ autoReveal: false, scrollTop: 950, viewportTop: 105, viewportBottom: 936, scrollLeft: 24, groups: scrolledGroups, read: scrolled.read })).toEqual({ id: "u2", offset: 12, left: 24 })
  expect(scrolled.count()).toBe(2)

  const revealGroups = [
    { id: "u1", top: 120, bottom: 420 },
    { id: "u2", top: 460, bottom: 820 },
    { id: "u3", top: 980, bottom: 1200 },
  ]
  const revealed = trackReads<{ readonly id: string; readonly top: number; readonly bottom: number }>((group) => group)
  expect(visibleCanvasAnchor({ autoReveal: true, scrollTop: 0, viewportTop: 105, viewportBottom: 936, scrollLeft: 0, groups: revealGroups, read: revealed.read })).toEqual({ id: "u1", offset: 15, left: 0 })
  expect(revealed.count()).toBe(1)
})
