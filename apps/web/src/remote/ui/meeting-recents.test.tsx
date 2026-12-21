import { describe, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import {
  createMeetingWorkspace,
  parseMeetingListResponse,
  parseMeetingSummaryResponse,
  type MeetingRecentItem,
} from "../meeting"
import { MeetingScreenHost } from "./meeting-jump"
import { MeetingSurface } from "./meeting-surfaces"
import {
  MeetingListSchema,
  MeetingIntelligenceSchema,
  MeetingSnapshotSchema,
} from "../../../../shared/src/protocol/generated/v5/ycoding/v5/meeting_pb"
import { readWireMessage, writeWireMessage } from "../wire"

const scope = { deviceID: "machine", generation: 1 }
const workspaceID = "wsp_browser"

const recentPayload = [
    {
      meeting_id: "meet_alpha",
      session_id: "ses_alpha",
      title: "Release planning",
      status: "stopped",
      created_at: "2026-12-19T10:00:00Z",
      updated_at: "2026-12-19T10:26:00Z",
      elapsed_ms: 506_000,
    },
    {
      meeting_id: "meet_beta",
      session_id: "ses_beta",
      title: "Design handoff",
      status: "stopped",
      created_at: "2026-12-18T09:00:00Z",
      updated_at: "2026-12-18T09:18:00Z",
    },
  ]

const reopenedNotes = writeWireMessage(MeetingIntelligenceSchema, {
  meeting_id: "meet_alpha",
  summary: "Mac build passed testing.",
  plan: "1. Share crash report.",
  segments: [
    { id: "seg-1", text: "Smoke test passed.", source: "remote", start_ms: 407_000, end_ms: 412_000 },
  ],
  findings: [{ id: "f1", text: "Start beta Monday.", status: "confirmed", segment_ids: ["seg-1"] }],
  proposals: [{ id: "p1", text: "Send crash report Friday.", status: "pending", segment_ids: ["seg-1"] }],
})

describe("meeting recents, reopen and rename (23 / 27)", () => {
  test("switching workspaces discards late meeting history and a pending recap from the old workspace", async () => {
    const delayed = Promise.withResolvers<void>()
    const calls: string[] = []
    const desk = createMeetingWorkspace({
      request: async (_, operation, request) => {
        calls.push(`${operation}:${request?.workspaceID}`)
        if (request?.workspaceID === workspaceID) await delayed.promise
        if (operation === "meeting.list") return { status: "ok", value: [recentPayload[request?.workspaceID === workspaceID ? 0 : 1]] }
        if (operation === "meeting.intelligence" && request?.input?.meeting_id === "meet_alpha") {
          return { status: "ok", value: { meeting_id: "meet_alpha", segments: [], findings: [], proposals: [] } }
        }
        throw new Error(`unexpected ${operation}`)
      },
    }, () => scope)
    const list = desk.listRecent(scope, workspaceID)
    const recap = desk.openRecent(scope, workspaceID, parseMeetingListResponse(recentPayload)[0]!)
    await desk.listRecent(scope, "wsp_next")
    delayed.resolve()
    await list
    expect(desk.recent().map(item => item.title)).toEqual(["Design handoff"])
    expect(await recap).toBe(false)
    expect(desk.reopened()).toBeUndefined()
    expect(calls).toEqual(["meeting.list:wsp_browser", "meeting.intelligence:wsp_browser", "meeting.list:wsp_next"])
  })

  test("parses meeting.list and meeting.rename responses strictly without fabricating elapsed time", () => {
    const list = parseMeetingListResponse(readWireMessage(MeetingListSchema, writeWireMessage(MeetingListSchema, recentPayload)))
    expect(list).toHaveLength(2)
    expect(list[0]).toEqual({
      id: "meet_alpha",
      sessionID: "ses_alpha",
      title: "Release planning",
      status: "stopped",
      createdAt: "2026-12-19T10:00:00Z",
      updatedAt: "2026-12-19T10:26:00Z",
      elapsedMs: 506_000,
    })
    expect(list[1]!.elapsedMs).toBeUndefined()
    expect(parseMeetingListResponse({ invalid: true })).toEqual([])

    const renamed = parseMeetingSummaryResponse({
      ...recentPayload[0],
      title: "Release planning v2",
    })
    expect(renamed?.title).toBe("Release planning v2")
    expect(renamed?.id).toBe("meet_alpha")
    expect(parseMeetingSummaryResponse({ title: "Missing ID" })).toBeUndefined()
  })

  test("listRecent, openRecent and rename call real meeting RPCs without starting capture", async () => {
    const calls: string[] = []
    let storedTitle = "Release planning"
    const desk = createMeetingWorkspace(
      {
        request: async (_, operation, request) => {
          calls.push(operation)
          if (operation === "meeting.list") {
            return {
              status: "ok",
              value: [
                  { ...recentPayload[0], title: storedTitle },
                  recentPayload[1],
              ],
            }
          }
          if (operation === "meeting.intelligence") {
            expect(request?.input?.meeting_id).toBe("meet_alpha")
            return {
              status: "ok",
              value: {
                meeting_id: "meet_alpha",
                summary: "Mac build passed testing.",
                plan: "1. Share crash report.",
                segments: [{ id: "seg-1", text: "Smoke test passed.", source: "remote", start_ms: 407_000, end_ms: 412_000 }],
                findings: [],
                proposals: [],
              },
            }
          }
          if (operation === "meeting.rename") {
            expect(request?.input?.meeting_id).toBe("meet_alpha")
            expect(typeof request?.input?.request_id).toBe("string")
            storedTitle = String(request?.input?.title)
            return {
              status: "ok",
              value: { ...recentPayload[0], title: storedTitle },
            }
          }
          throw new Error(`unexpected ${operation}`)
        },
      },
      () => scope,
    )

    const items = await desk.listRecent(scope, workspaceID, "plan")
    expect(items).toHaveLength(2)
    expect(items[0]!.title).toBe("Release planning")

    const opened = await desk.openRecent(scope, workspaceID, items[0]!)
    expect(opened).toBe(true)
    expect(desk.reopened()?.item.id).toBe("meet_alpha")
    expect(desk.reopened()?.notes.segments).toHaveLength(1)
    expect(desk.room()).toBeUndefined()

    const renamed = await desk.rename(scope, workspaceID, "meet_alpha", "Mac beta launch")
    expect(renamed?.title).toBe("Mac beta launch")
    expect(desk.reopened()?.item.title).toBe("Mac beta launch")
    expect(calls).toEqual(["meeting.list", "meeting.intelligence", "meeting.rename"])
  })

  test("meeting history and a saved recap are visible only in their original workspace", async () => {
    const desk = createMeetingWorkspace({
      request: async (_, operation, request) => {
        expect(request?.workspaceID).toBe(workspaceID)
        if (operation === "meeting.list") return { status: "ok", value: recentPayload }
        if (operation === "meeting.intelligence" && request?.input?.meeting_id === "meet_alpha") {
          return { status: "ok", value: { meeting_id: "meet_alpha", summary: "Team notes", segments: [], findings: [], proposals: [] } }
        }
        throw new Error(`unexpected ${operation}`)
      },
    }, () => scope)
    const items = await desk.listRecent(scope, workspaceID)
    expect(await desk.openRecent(scope, workspaceID, items[0]!)).toBe(true)
    const render = (workspace: string, screen: "home" | "recap") => renderToString(() => (
      <MeetingScreenHost meeting={desk} connected deviceID={scope.deviceID} generation={scope.generation} workspaceID={workspace} initialScreen={screen} />
    ))
    for (const screen of ["home", "recap"] as const) {
      expect(render(workspaceID, screen)).toContain("Release planning")
      expect(render("wsp_next", screen)).not.toContain("Release planning")
    }
  })

  test("rename failure preserves the previous title and surfaces the real error", async () => {
    const desk = createMeetingWorkspace(
      {
        request: async (_, operation) => {
          if (operation === "meeting.rename") {
            return { status: "failed", error: { code: "invalid_message", message: "Title must not be empty." } }
          }
          if (operation === "meeting.intelligence") {
            return {
              status: "ok",
              value: {
                meeting_id: "meet_alpha",
                summary: "Mac build passed testing.",
                segments: [],
                findings: [],
                proposals: [],
              },
            }
          }
          throw new Error(`unexpected ${operation}`)
        },
      },
      () => scope,
    )

    const item: MeetingRecentItem = {
      id: "meet_alpha",
      sessionID: "ses_alpha",
      title: "Release planning",
      status: "stopped",
      createdAt: "2026-12-19T10:00:00Z",
      updatedAt: "2026-12-19T10:26:00Z",
      elapsedMs: 506_000,
    }
    await desk.openRecent(scope, workspaceID, item)
    expect(await desk.rename(scope, workspaceID, "meet_alpha", "Renamed")).toBeUndefined()
    expect(desk.reopened()?.item.title).toBe("Release planning")
    expect(desk.error()).toContain("Title must not be empty.")
  })

  test("MeetingSurface renders real recent rows on Home (23) and reopened recap title (27) without live snapshot", () => {
    const desk = createMeetingWorkspace({ request: async () => ({ status: "ok", value: recentPayload }) }, () => scope)
    const home = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="home"
        recent={[
          { id: "meet_alpha", title: "Release planning", when: "2026-12-19T10:26:00Z", elapsedMs: 506_000 },
          { id: "meet_beta", title: "Design handoff", when: "2026-12-18T09:18:00Z" },
        ]}
      />
    ))
    expect(home).toContain("Release planning")
    expect(home).toContain("08:26")
    expect(home).toContain("Design handoff")
    expect(home).toContain("--:--")

    const recap = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="recap"
        titleOverride="Mac beta launch"
        notes={reopenedNotes}
        onRename={async () => undefined}
      />
    ))
    expect(recap).toContain("Mac beta launch")
    expect(recap).toContain("Mac build passed testing.")
    expect(recap).toContain("1. Share crash report.")
    expect(recap).toContain("Saved")
    expect(recap).not.toContain("Local display rename only")

    const liveRenameCheck = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="live"
        snapshot={writeWireMessage(MeetingSnapshotSchema, {
          meeting_id: "meet_alpha",
          session_id: "ses_alpha",
          title: "Mac beta launch",
          phase: "listening",
          mode: "when-addressed",
          revision: 3,
          muted: false,
          speaking: false,
          speaking_enabled: false,
          dropped_audio_ms: 0,
        })}
        notes={reopenedNotes}
      />
    ))
    expect(liveRenameCheck).toContain("Mac beta launch")
  })
})
