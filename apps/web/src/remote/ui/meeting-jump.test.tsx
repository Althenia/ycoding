import { describe, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import {
  createMeetingWorkspace,
  isLiveTranslateSnapshot,
  isMeetingJumpScreen,
  readMeetingScreen,
} from "../meeting"
import { MeetingSurface } from "./meeting-surfaces"
import { MeetingTranslationView } from "./meeting-translation"
import { MeetingScreenHost, meetingScreenLabel } from "./meeting-jump"
import {
  MeetingIntelligenceSchema,
  MeetingSnapshotSchema,
} from "../../../../shared/src/protocol/generated/v5/ycoding/v5/meeting_pb"
import { writeWireMessage } from "../wire"

const scope = { deviceID: "machine", generation: 1 }

const rawListeningSnapshot = {
  meeting_id: "meeting_live",
  session_id: "ses_live",
  title: "Release planning",
  phase: "listening",
  mode: "when-addressed",
  revision: 4,
  muted: false,
  speaking: false,
  speaking_enabled: false,
  dropped_audio_ms: 0,
  latency_ms: 120,
  source: "meet-tab",
  include_mic: false,
}

const listeningSnapshot = writeWireMessage(MeetingSnapshotSchema, rawListeningSnapshot)

const liveTranslateSnapshot = writeWireMessage(MeetingSnapshotSchema, {
  meeting_id: "meeting_tr",
  session_id: "ses_tr",
  title: "Bilingual sync",
  phase: "listening",
  mode: "when-addressed",
  revision: 2,
  muted: false,
  speaking: false,
  speaking_enabled: false,
  dropped_audio_ms: 0,
  live_provider: "google",
  live_model: "gemini-4-live-translate",
})

const notesWithPlan = writeWireMessage(MeetingIntelligenceSchema, {
  meeting_id: "meeting_live",
  summary: "Mac build passed.",
  plan: "1. Collect crash report.\n2. Invite beta group.",
  segments: [
    { id: "seg-1", text: "Smoke test passed.", source: "remote", start_ms: 407_000, end_ms: 412_000 },
    { id: "seg-2", text: "เริ่มทดสอบวันจันทร์", source: "microphone", start_ms: 432_000, end_ms: 439_000 },
  ],
  findings: [{ id: "f1", text: "Hold public rollout.", status: "confirmed", segment_ids: ["seg-1"] }],
  proposals: [{ id: "p1", text: "Share crash report.", status: "pending", segment_ids: ["seg-2"] }],
})

describe("meeting jump targets and truthful live state (23–27, 42, 47, 113–114)", () => {
  test("recognizes only the 9 meeting jump screens (excluding settings 57)", () => {
    for (const id of [23, 24, 25, 26, 27, 42, 47, 113, 114]) {
      expect(isMeetingJumpScreen(id)).toBe(true)
      expect(readMeetingScreen(id)).toBeDefined()
      expect(meetingScreenLabel(readMeetingScreen(id)!).length).toBeGreaterThan(0)
    }
    for (const other of [0, 1, 22, 28, 41, 43, 46, 48, 57, 112, 115, NaN]) {
      expect(isMeetingJumpScreen(other)).toBe(false)
    }
  })

  test("does not fake paused or disconnected states when the real snapshot is listening", () => {
    const desk = createMeetingWorkspace({ request: async () => ({ status: "ok", value: listeningSnapshot }) }, () => scope)

    const pausedView = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="paused"
        snapshot={listeningSnapshot}
        notes={notesWithPlan}
      />
    ))
    expect(pausedView).toContain("Listening")
    expect(pausedView).toContain("Pause")
    expect(pausedView).not.toContain(">Resume<")
    expect(pausedView).toContain("not paused")

    const lostView = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="disconnected"
        snapshot={listeningSnapshot}
        notes={notesWithPlan}
      />
    ))
    expect(lostView).toContain("Listening")
    expect(lostView).not.toContain("Reconnecting…")
    expect(lostView).toContain("connected")
    expect(lostView).toContain("Smoke test passed.")
  })

  test("reports real gemini-4-live-translate status without fabricating translations", () => {
    expect(isLiveTranslateSnapshot(liveTranslateSnapshot)).toBe(true)
    expect(isLiveTranslateSnapshot(listeningSnapshot)).toBe(false)

    const activeTr = renderToString(() => (
      <MeetingTranslationView
        segments={notesWithPlan.segments}
        language="th"
        liveProvider="google"
        liveModel="gemini-4-live-translate"
        initialMode="both"
        onOpenTranscript={() => {}}
      />
    ))
    expect(activeTr).toContain("gemini-4-live-translate")
    expect(activeTr).toContain("single-stream")
    expect(activeTr).toContain("en")
    expect(activeTr).toContain("เริ่มทดสอบวันจันทร์")
    expect(activeTr).not.toContain("มาทดสอบผู้ให้บริการเสียงทั้งสองรายกัน")

    const inactiveTr = renderToString(() => (
      <MeetingTranslationView
        segments={notesWithPlan.segments}
        language="th"
        liveProvider="openai"
        liveModel="gpt-realtime"
        initialMode="both"
        onOpenTranscript={() => {}}
      />
    ))
    expect(inactiveTr).toContain("Translation unavailable (Thai)")
    expect(inactiveTr).toContain("gemini-4-live-translate")
  })

  test("renders recap plan and omits false Saved badge when no ended/notes state exists", () => {
    const desk = createMeetingWorkspace({ request: async () => ({ status: "ok", value: listeningSnapshot }) }, () => scope)

    const recap = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="recap"
        snapshot={writeWireMessage(MeetingSnapshotSchema, { ...rawListeningSnapshot, phase: "left" })}
        notes={notesWithPlan}
      />
    ))
    expect(recap).toContain("Plan")
    expect(recap).toContain("1. Collect crash report.")
    expect(recap).toContain("Saved")

    const emptyIdleRecap = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="recap"
        snapshot={writeWireMessage(MeetingSnapshotSchema, { ...rawListeningSnapshot, phase: "left" })}
        notes={writeWireMessage(MeetingIntelligenceSchema, { meeting_id: "meeting_live", segments: [], findings: [], proposals: [] })}
      />
    ))
    expect(emptyIdleRecap).not.toContain("> Saved<")
    expect(emptyIdleRecap).toContain("No speech detected")
  })

  for (const screen of ["recap", "empty"] as const) {
    test(screen + " never infers an ended or silent meeting from an absent, unread or unconfirmed record", () => {
      const desk = createMeetingWorkspace({ request: async () => { throw new Error("Unexpected request") } }, () => scope)
      const render = (phase?: string) => renderToString(() => <MeetingSurface
        meeting={desk} connected generation={1} initialScreen={screen}
        snapshot={phase ? writeWireMessage(MeetingSnapshotSchema, { ...rawListeningSnapshot, phase }) : undefined}
      />)
      const missing = render()
      expect(missing).toContain("No meeting selected")
      expect(missing).not.toMatch(/MEETING ENDED|MEETING IN PROGRESS|No speech|No transcript was created|Copy summary|Rename meeting|Export|00:00/)
      expect(missing).toContain("New meeting")
      expect(missing).toContain("Audio sources")
      for (const phase of ["idle", "ready", "leaving", "unreported", "interrupted"]) {
        expect(render(phase)).not.toMatch(/MEETING ENDED|No speech detected|No transcript was created/)
      }
      expect(render("left")).not.toMatch(/No speech detected|No transcript was created/)
    })
  }

  test("MeetingScreenHost renders standalone full-page region (no modal dialog) without implicit capture or mutations", () => {
    const calls: string[] = []
    const desk = createMeetingWorkspace({
      request: async (_, operation) => {
        calls.push(operation)
        throw new Error(`unexpected ${operation}`)
      },
    }, () => scope)

    const standalone = renderToString(() => (
      <MeetingScreenHost
        meeting={desk}
        connected
        generation={1}
        initialScreen="sources"
        readiness={{ ready: true, enabled: true, configured: true }}
      />
    ))
    expect(calls).toEqual([])
    expect(standalone).toContain("meeting-page-host")
    expect(standalone).toContain("meeting-page-host--standalone")
    expect(standalone).not.toContain("<dialog")
    expect(standalone).not.toContain("meeting-host-modal")
    expect(standalone).not.toContain("overlay--dialog")
    expect(standalone).toContain("Meeting sources")
    expect(standalone).toContain("System audio")
    expect(standalone).toContain("Meet tab")

    const inline = renderToString(() => (
      <MeetingScreenHost
        meeting={desk}
        connected
        generation={1}
        variant="inline"
        openScreen="home"
        readiness={{ ready: true, enabled: true, configured: true }}
      />
    ))
    expect(calls).toEqual([])
    expect(inline).toContain("meeting-page-host--inline")
    expect(inline).not.toContain("<dialog")
    expect(inline).toContain("New meeting")
    expect(inline).toContain("Start recording")
  })

  test("MeetingSurface matches v3 full-page layout cues without faking moving meters when paused or lost", () => {
    const desk = createMeetingWorkspace({ request: async () => ({ status: "ok", value: listeningSnapshot }) }, () => scope)

    const home = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="home"
        recent={[{ id: "meet_1", title: "Design handoff", when: "Today, 10:30", elapsedMs: 1_574_000 }]}
      />
    ))
    expect(home).toContain("meeting-home__sky")
    expect(home).toContain("meeting-ribbon")
    expect(home).toContain("meeting-record-dot")
    expect(home).toContain("meeting-meter")
    expect(home).toContain("Design handoff")
    expect(home).toContain("26:14")

    const live = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="live"
        snapshot={listeningSnapshot}
        notes={notesWithPlan}
      />
    ))
    expect(live).toContain("meeting-meter--moving")
    expect(live).toContain("meeting-entry__byline")
    expect(live).toContain("Live notes")

    const paused = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="paused"
        snapshot={writeWireMessage(MeetingSnapshotSchema, { ...rawListeningSnapshot, muted: true, reason: "Paused" })}
        notes={notesWithPlan}
      />
    ))
    expect(paused).not.toContain("meeting-meter--moving")

    const lost = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="disconnected"
        snapshot={writeWireMessage(MeetingSnapshotSchema, { ...rawListeningSnapshot, phase: "reconnecting", reason: "Track lost" })}
        notes={notesWithPlan}
      />
    ))
    expect(lost).not.toContain("meeting-meter--moving")
    expect(lost).toContain("Retry")

    const recap = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="recap"
        snapshot={writeWireMessage(MeetingSnapshotSchema, { ...rawListeningSnapshot, phase: "left" })}
        notes={notesWithPlan}
      />
    ))
    expect(recap).toContain("meeting-seg--underline")
    expect(recap).toContain("meeting-recap-grid")
  })
})
