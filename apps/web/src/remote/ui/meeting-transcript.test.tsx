import { describe, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { createMeetingWorkspace } from "../meeting"
import {
  MeetingIntelligenceSchema,
  MeetingSnapshotSchema,
} from "../../../../shared/src/protocol/generated/v5/ycoding/v5/meeting_pb"
import { writeWireMessage } from "../wire"
import { MeetingSurface } from "./meeting-surfaces"

const scope = { deviceID: "dev_alpha", generation: 1 }
const workspaceID = "wsp_alpha"
const meetingID = "meet_ordered"

const rawLiveSnapshot = {
  meeting_id: meetingID,
  session_id: "ses_ordered",
  title: "Ordered transcript check",
  phase: "listening",
  mode: "when-addressed",
  revision: 5,
  muted: false,
  speaking: false,
  speaking_enabled: false,
  dropped_audio_ms: 0,
  latency_ms: 95,
  source: "meet-tab",
  include_mic: false,
}

const rawMultiRefNotes = {
  meeting_id: meetingID,
  summary: "Hold rollout pending crash report verification.",
  segments: [
    { id: "seg-1", text: "Smoke test passed on macOS.", source: "remote", start_ms: 61_000, end_ms: 65_000 },
    { id: "seg-2", text: "Wait for crash report before release.", source: "microphone", start_ms: 125_000, end_ms: 131_000 },
    { id: "seg-3", text: "เริ่มทดสอบวันจันทร์", source: "chat", start_ms: 184_000, end_ms: 189_000 },
  ],
  findings: [
    {
      id: "f-multi",
      text: "Hold rollout until crash report lands.",
      status: "confirmed",
      segment_ids: ["seg-1", "seg-2", "seg-missing"],
    },
    {
      id: "f-question",
      text: "Should beta start with fifty users?",
      status: "question",
      segment_ids: ["seg-3"],
    },
  ],
  proposals: [
    {
      id: "p-multi",
      text: "Mina shares crash report and Monday invite list.",
      status: "pending",
      segment_ids: ["seg-2", "seg-3"],
    },
  ],
}

const liveSnapshot = writeWireMessage(MeetingSnapshotSchema, rawLiveSnapshot)

const endedSnapshot = writeWireMessage(MeetingSnapshotSchema, {
  meeting_id: meetingID,
  session_id: "ses_ordered",
  title: "Ordered transcript check",
  phase: "left",
  mode: "when-addressed",
  revision: 9,
  muted: true,
  speaking: false,
  speaking_enabled: false,
  dropped_audio_ms: 0,
  source: "meet-tab",
  include_mic: false,
})

const multiRefNotes = writeWireMessage(MeetingIntelligenceSchema, rawMultiRefNotes)

const planOnlyNotes = writeWireMessage(MeetingIntelligenceSchema, {
  meeting_id: meetingID,
  plan: "1. Verify audio device.\n2. Re-run capture.",
  segments: [],
  findings: [],
  proposals: [],
})

async function withLocalStorage<T>(seed: Record<string, string>, run: () => Promise<T>): Promise<T> {
  const store = new Map(Object.entries(seed))
  const localStorage = {
    getItem: (key: string) => store.get(key) ?? null,
    setItem: (key: string, value: string) => {
      store.set(key, value)
    },
    removeItem: (key: string) => {
      store.delete(key)
    },
  }
  const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", {
    configurable: true,
    value: { localStorage },
  })
  try {
    return await run()
  } finally {
    if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
    else delete (globalThis as { window?: unknown }).window
  }
}

describe("Web meetings #24–27 transcript actions, bookmarks, export, position and recap", () => {
  test("renders all evidence time links in order with Go to labels and marks missing refs unavailable", () => {
    const desk = createMeetingWorkspace({ request: async () => ({ status: "ok", value: liveSnapshot }) }, () => scope)
    const recapHtml = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="recap"
        snapshot={endedSnapshot}
        notes={multiRefNotes}
      />
    ))

    expect(recapHtml).toContain('aria-label="Go to 01:01"')
    expect(recapHtml).toContain('aria-label="Go to 02:05"')
    expect(recapHtml).toContain('aria-label="Go to 03:04"')
    expect(recapHtml).toContain('data-start-ms="61000"')
    expect(recapHtml).toContain('data-start-ms="125000"')
    expect(recapHtml).toContain('data-start-ms="184000"')
    expect(recapHtml).toContain("seg-missing (unavailable)")
    expect(recapHtml).not.toMatch(/<button[^>]*>seg-missing<\/button>/)

    const liveHtml = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="live"
        snapshot={liveSnapshot}
        notes={multiRefNotes}
      />
    ))
    expect(liveHtml).toContain('aria-label="Go to 01:01"')
    expect(liveHtml).toContain('aria-label="Go to 02:05"')
    expect(liveHtml).toContain("seg-missing (unavailable)")
    expect(liveHtml).not.toContain('aria-selected="false"')
    expect(liveHtml).toContain('datetime="PT61S"')
    expect(liveHtml).toContain('title="01:01–01:05"')
  })

  test("preserves exact source order and wires Recap tablist/tabpanel and Export menu ARIA", () => {
    const desk = createMeetingWorkspace({ request: async () => ({ status: "ok", value: endedSnapshot }) }, () => scope)
    const html = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="recap"
        snapshot={endedSnapshot}
        notes={multiRefNotes}
      />
    ))

    const idx1 = html.indexOf('data-segment="seg-1"')
    const idx2 = html.indexOf('data-segment="seg-2"')
    const idx3 = html.indexOf('data-segment="seg-3"')
    expect(idx1).toBeGreaterThan(-1)
    expect(idx2).toBeGreaterThan(idx1)
    expect(idx3).toBeGreaterThan(idx2)

    expect(html).toContain('aria-haspopup="menu"')
    expect(html).toContain('role="tabpanel"')
    expect(html).toContain("aria-controls=")
    expect(html).toContain("aria-labelledby=")
  })

  test("renders plan-only recap instead of falsely falling through to No speech detected", () => {
    const desk = createMeetingWorkspace({ request: async () => ({ status: "ok", value: endedSnapshot }) }, () => scope)
    const html = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="recap"
        snapshot={endedSnapshot}
        notes={planOnlyNotes}
      />
    ))
    expect(html).toContain("Plan")
    expect(html).toContain("1. Verify audio device.")
    expect(html).not.toContain("No speech detected")
  })

  test("loads scoped bookmarks on a reopened recap that has no live snapshot", async () => {
    const key = `ycoding.meeting.bookmarks.${scope.deviceID}.${workspaceID}.${meetingID}`
    const otherKey = `ycoding.meeting.bookmarks.${scope.deviceID}.wsp_other.${meetingID}`
    await withLocalStorage({ [key]: JSON.stringify(["seg-2"]), [otherKey]: JSON.stringify(["seg-3"]) }, async () => {
      const desk = createMeetingWorkspace(
        {
          request: async (_, operation) => {
            if (operation === "meeting.intelligence") {
              return { status: "ok", value: rawMultiRefNotes }
            }
            throw new Error(`unexpected ${operation}`)
          },
        },
        () => scope,
      )
      const reopened = await desk.openRecent(scope, workspaceID, {
        id: meetingID,
        title: "Ordered transcript check",
        status: "stopped",
        createdAt: "2026-12-20T00:00:00Z",
        updatedAt: "2026-12-20T00:10:00Z",
      })
      expect(reopened).toBe(true)

      const html = renderToString(() => (
        <MeetingSurface
          meeting={desk}
          connected
          generation={1}
          initialScreen="recap"
          notes={desk.reopened()!.notes}
          titleOverride={desk.reopened()!.item.title}
        />
      ))
      expect(html).toContain('aria-label="Remove bookmark" aria-pressed="true"')
      expect(html).toContain("meeting-entry__mark--active")
      expect(html.match(/meeting-entry__mark--active/g)?.length).toBe(1)
    })
  })

  test("surfaces runtime action errors inline on live and recap surfaces", async () => {
    const desk = createMeetingWorkspace(
      {
        request: async (_, operation) => {
          if (operation === "meeting.start") return { status: "ok", value: { ...rawLiveSnapshot, phase: "listening", revision: 1 } }
          if (operation === "meeting.control") return { status: "failed", error: { code: "service_unavailable", message: "Participant busy." } }
          throw new Error(`unexpected ${operation}`)
        },
      },
      () => scope,
    )
    expect(await desk.start(scope, workspaceID, {}, "", undefined, () => {})).toBe(true)
    expect(await desk.act({ operation: "meeting.control", input: { action: "pause" } })).toBe(false)
    expect(desk.error()).toContain("Participant busy.")

    const liveHtml = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="live"
        snapshot={liveSnapshot}
        notes={multiRefNotes}
      />
    ))
    expect(liveHtml).toContain("Participant busy.")

    const recapHtml = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="recap"
        snapshot={endedSnapshot}
        notes={multiRefNotes}
      />
    ))
    expect(recapHtml).toContain("Participant busy.")
  })
})
