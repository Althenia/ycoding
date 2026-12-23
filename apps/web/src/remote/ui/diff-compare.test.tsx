import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import { renderToString } from "solid-js/web"

const sampleCaptured = [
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

test("diff-compare revision helpers distinguish boundaries, reject stale results, exclude unavailable patches, and keep unavailable revisions honest", async () => {
  const mod = await import("./diff-compare")
  const keyA = mod.revisionIdentityKey({ deviceID: "dev_1", sessionID: "ses_1", revisionEpoch: "ep_1", turnScope: "t1", revision: "captured" })
  const keyB = mod.revisionIdentityKey({ deviceID: "dev_1", sessionID: "ses_1", revisionEpoch: "ep_2", turnScope: "t1", revision: "captured" })
  const keyC = mod.revisionIdentityKey({ deviceID: "dev_1", sessionID: "ses_1", revisionEpoch: "ep_1", turnScope: "t1", revision: "working" })
  expect(keyA).not.toBe(keyB)
  expect(keyA).not.toBe(keyC)
  expect(mod.isRevisionResultCurrent(keyA, keyA)).toBe(true)
  expect(mod.isRevisionResultCurrent(keyA, keyB)).toBe(false)
  expect(mod.collectCopyableDiff([
    ...sampleCaptured,
    { placementMessageID: "msg_2", path: "src/bad.ts", additions: 0, deletions: 0, status: "modified" as const, files: [{ path: "src/bad.ts", additions: 0, deletions: 0, status: "modified" as const, diff: "stale-unavailable", unavailable: true }] },
  ])).toBe(
    "--- src/VoicePreview.tsx\n@@ -1 +1 @@\n-if (!session) return\n+await player.preview(voice)\n\n--- src/meeting.css\n@@ -1 +1 @@\n-height: auto\n+min-height: 84px",
  )
  expect(mod.resolveRevisionAvailability("working", undefined).available).toBe(false)
  expect(mod.resolveRevisionAvailability("branch", undefined).reason).toBe("Branch diff not read.")
  expect(mod.resolveRevisionAvailability("captured", { status: "ready", files: sampleCaptured }).available).toBe(true)
})

test("DiffCompare renders v3 revision tabs, Split/Unified radio toggle, totals, and honest unavailable boundary", async () => {
  const { DiffCompare } = await import("./diff-compare")
  const html = renderToString(() => (
    <DiffCompare
      deviceID="dev_1"
      sessionID="ses_1"
      revisionEpoch="ep_1"
      turnScope="Turn 3"
      captured={sampleCaptured}
      onOpenReview={() => undefined}
      onOpenRestore={() => undefined}
    />
  ))
  expect(html).toContain('role="tablist"')
  expect(html).toContain("Captured")
  expect(html).toContain("Working")
  expect(html).toContain("Branch")
  expect(html).toContain('role="radiogroup"')
  expect(html).toContain("Split")
  expect(html).toContain("Unified")
  expect(html).toContain("2 files changed")
  expect(html).toContain("+2")
  expect(html).toContain("−2")
  expect(html).toContain("VoicePreview.tsx")
  expect(html).toContain("meeting.css")
  expect(html).toContain("Copy diff")
  expect(html).toContain("Open review")
  expect(html).toContain("Restore changes")
})

test("changes-restore boundary matcher rejects mismatched session, message, epoch, or file list and disables unavailable restore", async () => {
  const mod = await import("./changes-restore")
  const boundary = {
    sessionID: "ses_1",
    messageID: "msg_turn_3",
    revisionEpoch: "ep_1",
    label: "Voice previews · Turn 3",
    files: sampleCaptured,
  }
  const key = mod.restoreBoundaryKey(boundary)
  expect(mod.isRestoreBoundaryMatch(boundary, { ...boundary })).toBe(true)
  expect(mod.isRestoreBoundaryMatch(boundary, { ...boundary, sessionID: "ses_2" })).toBe(false)
  expect(mod.isRestoreBoundaryMatch(boundary, { ...boundary, messageID: "msg_turn_2" })).toBe(false)
  expect(mod.isRestoreBoundaryMatch(boundary, { ...boundary, revisionEpoch: "ep_2" })).toBe(false)
  expect(mod.isRestoreBoundaryMatch(boundary, { ...boundary, files: [sampleCaptured[0]!] })).toBe(false)
  expect(key).not.toBe(mod.restoreBoundaryKey({ ...boundary, messageID: "msg_turn_2" }))

  const disabledHtml = renderToString(() => (
    <mod.ChangesRestore
      boundary={boundary}
      availability="unavailable"
      unavailableReason="Wait for the Session to finish before changing its files."
      onBack={() => undefined}
    />
  ))
  expect(disabledHtml).toContain("Voice previews · Turn 3")
  expect(disabledHtml).toContain("Undo changes…")
  expect(disabledHtml).toContain("disabled")
  expect(disabledHtml).toContain("Wait for the Session to finish")
  expect(disabledHtml).toContain("Copy diff")
  expect(disabledHtml).toContain("Back to changes")

  const stagedHtml = renderToString(() => (
    <mod.ChangesRestore
      boundary={boundary}
      staged={{ messageID: "msg_turn_2", label: "Turn 2", files: ["src/VoicePreview.tsx"] }}
      availability="available"
    />
  ))
  expect(stagedHtml).toContain("Undone from Turn 2 onward")
  expect(stagedHtml).toContain("src/VoicePreview.tsx")
  expect(stagedHtml).toContain('data-action="redo-restore"')
  expect(stagedHtml).not.toContain('data-action="review-restore"')
})

test("review-changes-panel binds decisions to exact content hash and retires stale marks after edits", async () => {
  const mod = await import("./review-changes-panel")
  const fileV1 = { path: "src/VoicePreview.tsx", placementMessageID: "msg_1", additions: 1, deletions: 1, patchHash: "hash_v1" }
  const fileV2 = { ...fileV1, patchHash: "hash_v2" }
  const keyV1 = mod.fileReviewRevisionKey("ses_1", "ep_1", fileV1)
  const keyV2 = mod.fileReviewRevisionKey("ses_1", "ep_1", fileV2)
  expect(keyV1).not.toBe(keyV2)
  expect(keyV1).not.toBe(mod.fileReviewRevisionKey("ses_2", "ep_1", fileV1))
  expect(keyV1).not.toBe(mod.fileReviewRevisionKey("ses_1", "ep_2", fileV1))

  const marks = new Map([[keyV1, { status: "reviewed" as const, updatedAt: 1 }]])
  const fresh = mod.reconcileReviewMarks("ses_1", "ep_1", [fileV1], marks)
  expect(fresh[0]?.status).toBe("reviewed")
  expect(fresh[0]?.stale).toBe(false)

  const stale = mod.reconcileReviewMarks("ses_1", "ep_1", [fileV2], marks)
  expect(stale[0]?.status).toBeUndefined()
  expect(stale[0]?.stale).toBe(true)

  const html = renderToString(() => (
    <mod.ReviewChangesPanel
      sessionID="ses_1"
      revisionEpoch="ep_1"
      files={[fileV1]}
      persistence="session-local"
      onOpenDiff={() => undefined}
      onOpenTeamReview={() => undefined}
    />
  ))
  expect(html).toContain("Review changes")
  expect(html).toContain("Team review")
  expect(html).toContain("Needs work")
  expect(html).toContain("Mark reviewed")
  expect(html).toContain("View diff")
  expect(html).toContain("not synced to the machine")
})

test("diff-compare, changes-restore, and review-changes-panel CSS use tokens only with full accessibility media queries", () => {
  for (const name of ["diff-compare.css", "changes-restore.css", "review-changes-panel.css"]) {
    const css = readFileSync(join(import.meta.dir, name), "utf8")
    expect(css, name).toContain("--yc-")
    expect(css, name).toContain(":focus-visible")
    expect(css, name).toContain("@media (prefers-reduced-motion: reduce)")
    expect(css, name).toContain("@media (forced-colors: active)")
    expect(css, name).toContain("var(--yc-hit-min)")
    expect(css.match(/#[0-9a-fA-F]{3,8}\b/g), name).toBeNull()
  }
})

test("a restore cannot use a replaced patch at the same path and message", async () => {
  const { isRestoreBoundaryMatch } = await import("./changes-restore")
  const boundary = { sessionID: "ses_1", messageID: "msg_1", label: "Selected turn", files: sampleCaptured }
  const changed = sampleCaptured.map(file => ({ ...file, files: file.files.map(patch => ({ ...patch, diff: "@@ -1 +1 @@\n-before\n+after" })) }))
  expect(isRestoreBoundaryMatch(boundary, { ...boundary, files: changed })).toBe(false)
  expect(isRestoreBoundaryMatch(boundary, { ...boundary, files: [...sampleCaptured].reverse() })).toBe(true)
})

test("a sibling turn editing the same path does not retire another review", async () => {
  const { reconcileReviewMarks, fileReviewRevisionKey } = await import("./review-changes-panel")
  const file = { path: "src/a", placementMessageID: "a", patchHash: "version", additions: 1, deletions: 0 }
  const key = fileReviewRevisionKey("s", "e", file)
  const entries = reconcileReviewMarks("s", "e", [file, { ...file, placementMessageID: "b" }], new Map([[key, { status: "reviewed", updatedAt: 1 }]]))
  expect(entries.map(entry => entry.stale)).toEqual([false, false])
})

test("a captured file row never displays or offers to copy an unavailable patch", async () => {
  const { FileChangeRow } = await import("./file-change-card")
  const file = sampleCaptured[0]!
  const html = renderToString(() => <FileChangeRow
    file={() => ({ ...file, files: [{ ...file.files[0]!, diff: "withdrawn-content", unavailable: true }] })}
    selection={{ open: true, toggle: () => undefined }}
  />)
  expect(html).toContain("Diff unavailable for this file.")
  expect(html).not.toContain("withdrawn-content")
  expect(html).not.toContain('data-action="copy-file-diff"')
})

test("the same path in two placements keeps each turn's own totals", async () => {
  const { FileChangeCard } = await import("./file-change-card")
  const first = sampleCaptured[0]!
  const second = { ...first, placementMessageID: "msg_2", additions: 7, deletions: 3 }
  const html = renderToString(() => <FileChangeCard files={() => [first, second]} inCompanion />)
  const text = html.replaceAll(/<[^>]*>/g, "")
  expect(text).toContain("+7")
  expect(text).toContain("−3")
})
