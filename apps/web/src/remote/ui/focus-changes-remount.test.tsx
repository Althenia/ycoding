import { afterAll, beforeAll, expect, mock, test } from "bun:test"
import { renderToString } from "solid-js/web"
import * as context from "../context"
import * as panel from "./review-changes-panel"
import type { ReviewChangesPanelProps } from "./review-changes-panel"

const priorWindow = (globalThis as { window?: unknown }).window
const listeners = new Set<(event: Event) => void>()
beforeAll(() => {
  Object.defineProperty(globalThis, "window", {
    configurable: true,
    value: {
      innerHeight: 936,
      visualViewport: { height: 936 },
      addEventListener: (type: string, listener: (event: Event) => void) => type === "ycoding-screen" && listeners.add(listener),
      removeEventListener: (_: string, listener: (event: Event) => void) => listeners.delete(listener),
      dispatchEvent: () => true,
    },
  })
})
afterAll(() => {
  Object.defineProperty(globalThis, "window", { configurable: true, value: priorWindow })
})

const file = {
  placementMessageID: "msg_1",
  path: "src/app.py",
  additions: 1,
  deletions: 1,
  status: "modified" as const,
  files: [{ path: "src/app.py", additions: 1, deletions: 1, status: "modified" as const, diff: "@@ -1 +1 @@\n-a\n+b", unavailable: false }],
}
const session = { id: "ses_1" }
const real = { ...context }
const realPanel = { ...panel }
const shown: ReviewChangesPanelProps[] = []
await mock.module("../context", () => ({
  ...real,
  useRemote: () => ({
    state: () => ({
      activeDeviceID: "dev_1",
      activeSessionID: session.id,
      generation: 1,
      connection: { kind: "connected" },
      view: { id: session.id, sourceEpoch: "ep_1", messages: [], capturedChanges: [file], requests: [] },
    }),
    select: (pick: (state: { view?: undefined }) => unknown) => () => pick({}),
    scope: () => ({ deviceID: "dev_1", sessionID: session.id }),
    store: { selectionFence: () => 1, link: { request: async () => ({ status: "ok", value: { data: [file] } }) } },
  }),
}))
await mock.module("./review-changes-panel", () => ({
  ...realPanel,
  ReviewChangesPanel: (props: ReviewChangesPanelProps) => {
    shown.push(props)
    return realPanel.ReviewChangesPanel(props)
  },
}))
afterAll(async () => {
  await mock.module("../context", () => real)
  await mock.module("./review-changes-panel", () => realPanel)
})

test("Review files with a marked file survives a wide to narrow to wide remount, and another Session starts on Changes with no marks", async () => {
  const { FocusChanges } = await import("./focus-changes")
  const { createReadingRoom } = await import("./reading-room")
  const { createAtelierView } = await import("./atelier-view")
  let phone = false
  const room = createReadingRoom(createAtelierView(() => phone, null), () => true, () => phone)
  const open = () => {
    listeners.clear()
    return renderToString(() => FocusChanges({ room }))
  }

  open()
  listeners.forEach((listener) => listener(new CustomEvent("ycoding-screen", { detail: 22 })))
  expect(open()).toContain('data-active-section="review"')
  const marked = shown.at(-1)!
  const entry = marked.files[0]!
  marked.onMarksChange!(new Map([[panel.fileReviewRevisionKey("ses_1", "ep_1", entry), { status: "reviewed", updatedAt: 1 }]]))

  phone = true
  const narrow = open()
  expect(narrow).toContain('data-active-section="review"')
  expect(narrow).toContain('data-review-status="reviewed"')
  phone = false
  const wide = open()
  expect(wide).toContain('data-active-section="review"')
  expect(wide).toContain('data-review-status="reviewed"')

  session.id = "ses_2"
  const other = open()
  expect(other).toContain('data-active-section="changes"')
  listeners.forEach((listener) => listener(new CustomEvent("ycoding-screen", { detail: 22 })))
  expect(open()).not.toContain('data-review-status="reviewed"')
  expect(shown.at(-1)!.marks?.size).toBe(0)
})
