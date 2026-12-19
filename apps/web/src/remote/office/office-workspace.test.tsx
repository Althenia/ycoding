import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { OfficeWorkspace, officeRoomLabel } from "./OfficeWorkspace"
import type { OfficePreferences, OfficeSnapshot } from "./types"

const prefs: OfficePreferences = {
  version: 1,
  motion: "system",
  bubbles: "status",
  labels: true,
  followSelected: false,
  quality: "standard",
}

const snapshot: OfficeSnapshot = {
  scope: "owner_1:dev_1",
  connection: "ready",
  totalSessions: 1,
  activityStatus: "ready",
  actors: [
    {
      id: "ses_lead",
      sessionID: "ses_lead",
      kind: "session",
      name: "Atlas",
      role: "Master",
      title: "Coordinate release",
      selected: true,
      status: "working",
      statusText: "Running checks",
      source: "projection",
      unknownOutcome: false,
    },
    {
      id: "ses_iris",
      sessionID: "ses_iris",
      kind: "task",
      name: "Iris",
      role: "Worker",
      title: "Verify voice playback",
      selected: false,
      status: "tool",
      statusText: "Reading logs",
      source: "projection",
      unknownOutcome: false,
      taskState: "running",
      teamRootSessionID: "ses_lead",
    },
  ],
  team: { status: "ready", rootActorID: "ses_lead", total: 1, shown: 1, more: false },
  cues: [],
  overflow: 0,
}

test("officeRoomLabel returns readable names for block, lounge, and hall", () => {
  expect(officeRoomLabel("block")).toBe("Work pods")
  expect(officeRoomLabel("lounge")).toBe("Lounge")
  expect(officeRoomLabel("hall")).toBe("Hall")
})

test("Screen 87 OfficeWorkspace exposes interactive room selector and agent task actions", () => {
  const html = renderToString(() => (
    <OfficeWorkspace
      snapshot={snapshot}
      preferences={prefs}
      renderKey="office-test"
      requestCount={0}
      onSelectSession={() => {}}
      onNormalView={() => {}}
      onShowRequests={() => {}}
      onLoadMoreTeam={() => {}}
    />
  ))
  expect(html).toContain('aria-label="Office rooms"')
  expect(html).toContain("Work pods")
  expect(html).toContain("Lounge")
  expect(html).toContain("Hall")
  expect(html).toContain("Atlas")
  expect(html).toContain("Iris")
  expect(html).toContain('data-room="block"')
})

test("Screen 87 OfficeWorkspace separates station and room chips into a flow toolbar above the canvas", async () => {
  const html = renderToString(() => (
    <OfficeWorkspace
      snapshot={snapshot}
      preferences={prefs}
      renderKey="office-test"
      requestCount={0}
      onSelectSession={() => {}}
      onNormalView={() => {}}
      onShowRequests={() => {}}
      onLoadMoreTeam={() => {}}
    />
  ))
  const css = await Bun.file(new URL("office.css", import.meta.url)).text()
  expect(html).toContain("office-workspace__toolbar")
  expect(css).not.toMatch(/\.office-rooms\s*\{[^}]*position\s*:\s*absolute/)
  expect(css).not.toMatch(/\.office-workspace__station\s*\{[^}]*position\s*:\s*absolute/)
})
