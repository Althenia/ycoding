import { afterAll, beforeAll, expect, mock, test } from "bun:test"
import { renderToString } from "solid-js/web"
import * as context from "../context"

const priorWindow = (globalThis as { window?: unknown }).window
beforeAll(() => {
  if (typeof globalThis.window !== "undefined") return
  Object.defineProperty(globalThis, "window", {
    configurable: true,
    value: {
      innerHeight: 936,
      visualViewport: { height: 936 },
      addEventListener: () => undefined,
      removeEventListener: () => undefined,
      dispatchEvent: () => true,
    },
  })
})
afterAll(() => {
  if (priorWindow === undefined) delete (globalThis as { window?: unknown }).window
})

const sampleFiles = [
  {
    placementMessageID: "msg_1",
    path: "src/VoicePreview.tsx",
    additions: 1,
    deletions: 1,
    files: [{ diff: "@@ -1 +1 @@\n-if (!session) return\n+await player.preview(voice)", unavailable: false }],
  },
  {
    placementMessageID: "msg_1",
    path: "src/meeting.css",
    additions: 1,
    deletions: 1,
    files: [{ diff: "@@ -1 +1 @@\n-height: auto\n+min-height: 84px", unavailable: false }],
  },
]

const sampleReview = {
  status: "ready" as const,
  items: [
    {
      itemID: "rev_1",
      kind: "permission" as const,
      sessionID: "ses_1",
      sessionTitle: "Improve voice previews",
      action: "edit",
      resources: ["src/VoicePreview.tsx"],
      detail: "Edit src/VoicePreview.tsx",
    },
  ],
}

const real = { ...context }
await mock.module("../context", () => ({
  ...real,
  useRemote: () => ({
    state: () => ({
      activeDeviceID: "dev_1",
      activeSessionID: "ses_1",
      generation: 1,
      connection: { kind: "connected" },
      live: { status: "live", verified: true },
      mutations: [{ id: "review_rev_1", state: "sending" }],
      view: {
        id: "ses_1",
        sourceEpoch: "ep_1",
        messages: [],
        capturedChanges: sampleFiles,
        review: sampleReview,
      },
    }),
    select: (fn: (s: { view?: { capturedChanges?: typeof sampleFiles } }) => unknown) => () => fn({ view: { capturedChanges: sampleFiles } }),
    scope: () => ({ deviceID: "dev_1", sessionID: "ses_1" }),
    store: {
      selectionFence: () => 1,
      reloadReview: async () => undefined,
      link: { request: async () => ({ status: "ok", value: { data: sampleFiles } }) },
    },
  }),
}))
afterAll(async () => {
  await mock.module("../context", () => real)
})

test("FocusChanges renders changed totals, Copy diff, Open conversation, and per-file Copy action", async () => {
  const { FocusChanges } = await import("./focus-changes")
  const html = renderToString(() => FocusChanges({
    room: { events: () => [], tab: () => "Changes", setTab: () => undefined } as never,
  }))
  expect(html).toContain("2 files changed")
  expect(html).toContain("+2")
  expect(html).toContain("−2")
  expect(html).toContain('data-action="copy-diff"')
  expect(html).toContain('data-action="open-conversation"')
  expect(html).toContain('data-action="open-review"')
  expect(html).toContain("Captured")
  expect(html).toContain('data-action="copy-file-diff"')
  expect(html).toContain("Workspace files")
  expect(html).not.toContain('data-revision-tab="Working"')
  expect(html).not.toContain('data-revision-tab="Branch"')
  expect(html).not.toContain("Connect vcs.diff")
  expect(html).not.toContain('data-action="stage-revert"')
})

test("FocusReview renders View diff action and disables controls while a decision is sending", async () => {
  const { FocusReview } = await import("./focus-review")
  const html = renderToString(() => FocusReview({ onOpenSession: () => undefined, defaultSelected: "rev_1" }))
  expect(html).toContain('data-action="view-diff"')
  expect(html).toContain("View diff")
  expect(html).toContain('<fieldset disabled')
})
