import { afterAll, beforeAll, expect, mock, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import { renderToString } from "solid-js/web"
import * as context from "../context"
import { createChangesViews } from "./focus-changes-view"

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
    status: "modified" as const,
    files: [{ path: "src/VoicePreview.tsx", additions: 1, deletions: 1, status: "modified" as const, diff: "@@ -1 +1 @@\n-if (!session) return\n+await player.preview(voice)", unavailable: false }],
  },
  {
    placementMessageID: "msg_1",
    path: "src/meeting.css",
    additions: 1,
    deletions: 1,
    status: "modified" as const,
    files: [{ path: "src/meeting.css", additions: 1, deletions: 1, status: "modified" as const, diff: "@@ -1 +1 @@\n-height: auto\n+min-height: 84px", unavailable: false }],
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
        requests: [],
        requestsStatus: "ready",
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
    room: { events: () => [], tab: () => "Changes", setTab: () => undefined, changesView: createChangesViews() } as never,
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

test("FocusChanges never leaks stale capturedChanges when view.id does not match activeSessionID", async () => {
  const mod = await import("./focus-changes")
  expect(typeof (mod as { scopedChangesView?: unknown }).scopedChangesView).toBe("function")
  const fn = (mod as {
    scopedChangesView: (activeSessionID: string | undefined, view: { id: string; capturedChanges?: typeof sampleFiles } | undefined) => unknown
  }).scopedChangesView
  expect(fn("ses_2", { id: "ses_1", capturedChanges: sampleFiles })).toBeUndefined()
  expect(fn(undefined, { id: "ses_1", capturedChanges: sampleFiles })).toBeUndefined()
  expect(fn("ses_1", { id: "ses_1", capturedChanges: sampleFiles })?.valueOf()).toBeDefined()
})

test("FocusChanges diff helpers exclude unavailable patches, compare selected file by key, and render Inspect file + honest revision scope", async () => {
  const mod = await import("./focus-changes")
  const { collectCopyableDiffText } = mod as {
    collectCopyableDiffText: (files: readonly { readonly path: string; readonly files: readonly { readonly diff: string; readonly unavailable?: boolean }[] }[]) => string
  }
  expect(collectCopyableDiffText([
    { path: "a.ts", files: [{ diff: "@@ -1 +1 @@\n-old\n+new", unavailable: false }] },
    { path: "b.ts", files: [{ diff: "stale-unavailable-payload", unavailable: true }] },
  ])).toBe("--- a.ts\n@@ -1 +1 @@\n-old\n+new")

  const html = renderToString(() => mod.FocusChanges({
    room: { events: () => [], tab: () => "Changes", setTab: () => undefined, changesView: createChangesViews() } as never,
  }))
  expect(html).toContain('data-action="inspect-file"')
  expect(html).toContain("Captured revision")
  expect(html).toContain("Entire Session")
  expect(html).not.toContain('data-revision-tab="Working"')
  expect(html).not.toContain('data-revision-tab="Branch"')
  expect(html).not.toContain("Connect vcs.diff")
  expect(html).not.toContain('data-action="stage-revert"')
})

test("focus-changes.tsx guards stale view/clipboard/modal state, supports modal View toggle & keyboard nav, and keeps CSS token-clean", () => {
  const source = readFileSync(join(import.meta.dir, "focus-changes.tsx"), "utf8")
  expect(source).not.toContain("aria-pressed={current() === file}")
  expect(source).not.toContain("remote.select(state => state.view?.capturedChanges)")
  expect(source).toContain('data-mode-option=')
  expect(source).toContain("ArrowDown")
  expect(source).toContain("ArrowUp")
  expect(source).toContain("Home")
  expect(source).toContain("End")
  expect(source).toContain("signal.aborted")
  expect(source).toContain('state().connection.kind !== "connected"')
  const css = readFileSync(join(import.meta.dir, "focus-changes.css"), "utf8")
  expect(css).toContain("--yc-")
  expect(css).toContain(":focus-visible")
  expect(css).toContain("@media (prefers-reduced-motion: reduce)")
  expect(css).toContain("@media (forced-colors: active)")
  expect(css.match(/#[0-9a-fA-F]{3,8}\b/g)).toBeNull()
})

test("FocusChanges wires DiffCompare, ReviewChangesPanel, and ChangesRestore for screens 21/22/96/97/98 without localStorage or fake outcomes", async () => {
  const mod = await import("./focus-changes")
  const { computePatchHash } = mod as { computePatchHash: (file: (typeof sampleFiles)[number]) => string }
  const h1 = computePatchHash(sampleFiles[0]!)
  const h2 = computePatchHash({
    ...sampleFiles[0]!,
    files: [{ ...sampleFiles[0]!.files[0]!, diff: "@@ -1 +1 @@\n-if (!session) return\n+await player.preview(nextVoice)" }],
  })
  expect(h1).toMatch(/^[0-9a-f]{8}$/)
  expect(h1).not.toBe(h2)
  expect(h1).toBe(computePatchHash(sampleFiles[0]!))

  const source = readFileSync(join(import.meta.dir, "focus-changes.tsx"), "utf8")
  expect(source).toContain("DiffCompare")
  expect(source).toContain("ReviewChangesPanel")
  expect(source).toContain("ChangesRestore")
  expect(source).toContain('screen === 22')
  expect(source).toContain('screen === 98')
  expect(source).toContain('changeRevert("session.revert.stage"')
  expect(source).toContain('changeRevert("session.revert.clear"')
  expect(source).toContain('persistence="session-local"')
  expect(source).toContain('data-changes-section=')
  expect(source).not.toContain("localStorage")
  expect(source).not.toContain("sessionStorage")
  expect(source).not.toContain('role="tab"')
})

test("the Changes companion leads with Compare revisions, open file diffs, Copy diff and Open conversation; the rest is under More", async () => {
  const { FocusChanges } = await import("./focus-changes")
  const html = renderToString(() => FocusChanges({
    room: { events: () => [], tab: () => "Changes", setTab: () => undefined, changesView: createChangesViews() } as never,
  }))
  const lead = html.slice(0, html.indexOf("focus-changes__more"))
  const more = html.slice(html.indexOf("focus-changes__more"))
  for (const text of ['data-action="compare-revisions"', "2 files changed", "await player.preview(voice)", "min-height: 84px", 'data-action="copy-diff"', 'data-action="open-conversation"']) expect(lead).toContain(text)
  for (const text of ['data-changes-section="restore"', "Refresh", "Open full changes page", 'data-action="open-review"', "Workspace files", "Entire Session"]) expect(more).toContain(text)
})

test("the Review files view puts Team review first and offers one View diff, with its own name on the sync note", () => {
  const source = readFileSync(join(import.meta.dir, "review-changes-panel.tsx"), "utf8")
  expect(source.indexOf('data-action="team-review"')).toBeLessThan(source.indexOf(">Review changes</h3>"))
  expect(source.match(/data-action="view-diff"/g)).toHaveLength(1)
  expect(source).toContain('<details class="preferences__more"><summary>About review marks</summary>')
})
