import { describe, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import {
  buildMeetingExport,
  chooseMeetingPreferences,
  createMeetingWorkspace,
  DEFAULT_MEETING_PREFERENCES,
  describeSegmentSource,
  filterMeetingSegments,
  formatElapsedClock,
  formatSegmentStamp,
  isDisconnectedSnapshot,
  isPausedSnapshot,
  MEETING_PREFERENCES_KEY,
  meetingPhaseKind,
  meetingPreferences,
  normalizeMeetingPreferences,
  readMeetingScreen,
  resetStoredMeetingPreferences,
  textOf,
  validJoin,
} from "../meeting"
import { MeetingDefaults, MeetingSettingsPanel } from "./meeting-settings"
import { MeetingSurface } from "./meeting-surfaces"
import { MeetingEmptyState, MeetingTranslationView } from "./meeting-translation"
import {
  MeetingIntelligenceSchema,
  MeetingSnapshotSchema,
} from "../../../../shared/src/protocol/generated/v5/ycoding/v5/meeting_pb"
import { writeWireMessage } from "../wire"

const scope = { deviceID: "machine", generation: 1 }
const workspaceID = "wsp_browser"
const sessionID = "ses_private"

const baseSnapshot = {
  meeting_id: "meeting_exp",
  session_id: sessionID,
  title: "Release planning",
  phase: "listening",
  mode: "when-addressed",
  revision: 3,
  muted: false,
  speaking: false,
  speaking_enabled: false,
  dropped_audio_ms: 0,
  latency_ms: 140,
}

const sampleNotes = writeWireMessage(MeetingIntelligenceSchema, {
  meeting_id: "meeting_exp",
  summary: "The Mac build passed testing. Beta starts on Monday.",
  segments: [
    { id: "seg-1", text: "We passed Mac smoke tests.", source: "remote", start_ms: 407_000, end_ms: 412_000 },
    { id: "seg-2", text: "Mina owns the crash report by Friday.", source: "microphone", start_ms: 432_000, end_ms: 439_000 },
    { id: "seg-3", text: "สวัสดีครับ เริ่มทดสอบวันจันทร์", source: "chat", start_ms: 458_000, end_ms: 463_000 },
  ],
  findings: [{ id: "f1", text: "Mac build passed testing.", status: "confirmed", segment_ids: ["seg-1"] }],
  proposals: [{ id: "p1", text: "Mina owns the crash report by Friday.", status: "pending", segment_ids: ["seg-2"] }],
})

describe("meeting experience model (23–27, 42, 47)", () => {
  test("maps 1-based ycoding-screen details only for meeting screens and ignores all others", () => {
    expect(readMeetingScreen(23)).toBe("home")
    expect(readMeetingScreen(24)).toBe("live")
    expect(readMeetingScreen(25)).toBe("paused")
    expect(readMeetingScreen(26)).toBe("ask")
    expect(readMeetingScreen(27)).toBe("recap")
    expect(readMeetingScreen(42)).toBe("sources")
    expect(readMeetingScreen(47)).toBe("disconnected")
    for (const invalid of [0, -1, 1, 22, 28, 41, 43, 46, 48, 49, 24.5, NaN]) {
      expect(readMeetingScreen(invalid)).toBeUndefined()
    }
  })

  test("classifies paused, disconnected, live, home and recap snapshots truthfully", () => {
    const ready = writeWireMessage(MeetingSnapshotSchema, { ...baseSnapshot, phase: "ready" })
    const live = writeWireMessage(MeetingSnapshotSchema, baseSnapshot)
    const paused = writeWireMessage(MeetingSnapshotSchema, { ...baseSnapshot, muted: true, reason: "Paused" })
    const lost = writeWireMessage(MeetingSnapshotSchema, { ...baseSnapshot, phase: "reconnecting", reason: "Audio source disconnected; retrying" })
    const left = writeWireMessage(MeetingSnapshotSchema, { ...baseSnapshot, phase: "left" })

    expect(isPausedSnapshot(paused)).toBe(true)
    expect(isPausedSnapshot(live)).toBe(false)
    expect(isDisconnectedSnapshot(lost)).toBe(true)
    expect(isDisconnectedSnapshot(live)).toBe(false)
    expect(meetingPhaseKind(ready)).toBe("home")
    expect(meetingPhaseKind(live)).toBe("live")
    expect(meetingPhaseKind(paused)).toBe("paused")
    expect(meetingPhaseKind(lost)).toBe("lost")
    expect(meetingPhaseKind(left)).toBe("recap")
  })

  test("formats clocks, segment stamps, source labels and exports real summary and transcript", () => {
    expect(formatElapsedClock(504_000)).toBe("08:24")
    expect(formatSegmentStamp(407_000)).toBe("06:47")
    expect(describeSegmentSource("remote")).toBe("Remote / Meet tab")
    expect(describeSegmentSource("microphone")).toBe("You / microphone")
    expect(describeSegmentSource("chat")).toBe("Google Meet chat")
    expect(describeSegmentSource(undefined)).toBe("Audio source not recorded")

    const filtered = filterMeetingSegments(sampleNotes.segments, "ไทย", new Set(), false)
    expect(filtered).toHaveLength(0)
    const thai = filterMeetingSegments(sampleNotes.segments, "วันจันทร์", new Set(), false)
    expect(thai).toHaveLength(1)
    const marked = filterMeetingSegments(sampleNotes.segments, "", new Set(["seg-2"]), true)
    expect(marked).toHaveLength(1)
    expect(textOf(marked[0]!.id)).toBe("seg-2")

    const summaryExport = buildMeetingExport("Release planning", sampleNotes, "summary")
    expect(summaryExport).toContain("Release planning")
    expect(summaryExport).toContain("The Mac build passed testing.")
    expect(summaryExport).toContain("Mac build passed testing.")
    expect(summaryExport).toContain("Mina owns the crash report by Friday.")

    const transcriptExport = buildMeetingExport("Release planning", sampleNotes, "transcript")
    expect(transcriptExport).toContain("06:47")
    expect(transcriptExport).toContain("Remote / Meet tab")
    expect(transcriptExport).toContain("We passed Mac smoke tests.")
    expect(transcriptExport).toContain("สวัสดีครับ เริ่มทดสอบวันจันทร์")
  })

  test("pause, resume and retry send real meeting.control actions without replacing the meeting", async () => {
    const actions: string[] = []
    let current: Omit<typeof baseSnapshot, "revision"> & { revision: number; reason?: string } = { ...baseSnapshot }
    const desk = createMeetingWorkspace(
      {
        request: async (_, operation, request) => {
          if (operation === "meeting.start") return { status: "ok", value: { ...baseSnapshot, phase: "ready", revision: 1 } }
          if (operation === "meeting.join") return { status: "ok", value: current }
          if (operation === "meeting.control") {
            const action = String(request?.input?.action)
            actions.push(action)
            if (action === "pause") current = { ...current, revision: current.revision + 1, muted: true, reason: "Paused" }
            if (action === "resume") current = { ...current, revision: current.revision + 1, muted: false, reason: undefined }
            if (action === "retry") current = { ...current, revision: current.revision + 1, phase: "reconnecting", reason: "Audio source disconnected; retrying" }
            return { status: "ok", value: current }
          }
          throw new Error(`unexpected ${operation}`)
        },
      },
      () => scope,
    )
    expect(await desk.start(scope, workspaceID, {}, "", { meet: "abc-defg-hij", mode: "when-addressed", speaking_enabled: false }, () => {})).toBe(true)
    const pause = desk.act({ operation: "meeting.control", input: { action: "pause" } })
    const pending = renderToString(() => <MeetingSurface meeting={desk} connected generation={1} initialScreen="live" notes={sampleNotes} />)
    expect(pending).toContain("Pausing")
    expect(pending).not.toContain("meeting-meter--moving")
    expect(await pause).toBe(true)
    expect(isPausedSnapshot(desk.room()!.snapshot)).toBe(true)
    expect(await desk.act({ operation: "meeting.control", input: { action: "pause" } })).toBe(false)
    expect(await desk.act({ operation: "meeting.control", input: { action: "resume" } })).toBe(true)
    expect(await desk.act({ operation: "meeting.control", input: { action: "resume" } })).toBe(false)
    expect(isPausedSnapshot(desk.room()!.snapshot)).toBe(false)
    expect(await desk.act({ operation: "meeting.control", input: { action: "retry" } })).toBe(true)
    expect(isDisconnectedSnapshot(desk.room()!.snapshot)).toBe(true)
    expect(actions).toEqual(["pause", "resume", "retry"])
  })

  test("renders MeetingSurface for home (23), live (24), paused (25), ask (26), recap (27), sources (42) and disconnected (47)", () => {
    const desk = createMeetingWorkspace({ request: async () => ({ status: "ok", value: baseSnapshot }) }, () => scope)
    const home = renderToString(() => (
      <MeetingSurface meeting={desk} connected generation={1} initialScreen="home" />
    ))
    expect(home).toContain("New meeting")
    expect(home).toContain("Start recording")
    expect(home).toContain("Mic off")
    expect(home).toContain("Add Meet link")
    expect(home).toContain("Recent meetings")

    const sources = renderToString(() => (
      <MeetingSurface meeting={desk} connected generation={1} initialScreen="sources" />
    ))
    expect(sources).toContain("System audio")
    expect(sources).toContain("Meet tab")

    const live = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="live"
        snapshot={writeWireMessage(MeetingSnapshotSchema, baseSnapshot)}
        notes={sampleNotes}
      />
    ))
    expect(live).toContain("Transcript")
    expect(live).toContain("Live notes")
    expect(live).toContain("Pause")
    expect(live).toContain("Stop")
    expect(live).toContain("06:47")
    expect(live).toContain("สวัสดีครับ เริ่มทดสอบวันจันทร์")

    const paused = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="paused"
        snapshot={writeWireMessage(MeetingSnapshotSchema, { ...baseSnapshot, muted: true, reason: "Paused" })}
        notes={sampleNotes}
      />
    ))
    expect(paused).toContain("Paused")
    expect(paused).toContain("Resume")
    expect(paused).toContain("Stop")

    const ask = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="ask"
        snapshot={writeWireMessage(MeetingSnapshotSchema, baseSnapshot)}
        notes={sampleNotes}
      />
    ))
    expect(ask).toContain("Ask about this meeting")
    expect(ask).toContain("<h2>Live notes</h2>")
    expect(ask).not.toContain("Questions · Read-only")

    const recap = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="recap"
        snapshot={writeWireMessage(MeetingSnapshotSchema, { ...baseSnapshot, phase: "left" })}
        notes={sampleNotes}
      />
    ))
    expect(recap).toContain("Summary")
    expect(recap).toContain("Decisions")
    expect(recap).toContain("Next steps")
    expect(recap).toContain("Copy summary")
    expect(recap).toContain("Export")
    expect(recap).toContain("Bookmarks")

    const emptyRecap = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="recap"
        snapshot={writeWireMessage(MeetingSnapshotSchema, { ...baseSnapshot, phase: "left" })}
        notes={writeWireMessage(MeetingIntelligenceSchema, { meeting_id: "meeting_exp", segments: [], findings: [], proposals: [] })}
      />
    ))
    expect(emptyRecap).toContain("No speech detected")
    expect(emptyRecap).toContain("New meeting")
    expect(emptyRecap).toContain("Audio sources")

    const disconnected = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="disconnected"
        snapshot={writeWireMessage(MeetingSnapshotSchema, { ...baseSnapshot, phase: "reconnecting", reason: "Audio source disconnected; retrying" })}
        notes={sampleNotes}
      />
    ))
    expect(disconnected).toContain("Meeting audio paused. Reconnecting…")
    expect(disconnected).toContain("Retry")
    expect(disconnected).toContain("Stop")
    expect(disconnected).toContain("We passed Mac smoke tests.")
  })

  test("maps and renders v3 screens 57 (settings), 113 (translation) and 114 (no speech) truthfully", () => {
    expect(readMeetingScreen(57)).toBe("settings")
    expect(readMeetingScreen(113)).toBe("translation")
    expect(readMeetingScreen(114)).toBe("empty")

    expect(normalizeMeetingPreferences({ source: "system-audio", includeMic: true, language: "th", followLive: false })).toEqual({
      source: "system-audio",
      includeMic: true,
      language: "th",
      followLive: false,
    })
    expect(normalizeMeetingPreferences({ source: "invalid", language: "xx" })).toEqual(DEFAULT_MEETING_PREFERENCES)

    const settingsHtml = renderToString(() => (
      <MeetingSettingsPanel
        value={{ source: "system-audio", includeMic: true, language: "th", followLive: false }}
        onChange={() => {}}
        onOpenMeetings={() => {}}
        onOpenTranslation={() => {}}
      />
    ))
    expect(settingsHtml).toContain("Meetings")
    expect(settingsHtml).toContain("Reset")
    expect(settingsHtml).toContain("Recording defaults")
    expect(settingsHtml).toContain("System audio")
    expect(settingsHtml).toContain("Meet tab")
    expect(settingsHtml).toContain("Include my microphone")
    expect(settingsHtml).toContain("Transcript language")
    expect(settingsHtml).toContain("Follow latest speech")
    expect(settingsHtml).toContain("Meeting translation")
    expect(settingsHtml).toContain("Saved locally on this device")

    const translationHtml = renderToString(() => (
      <MeetingTranslationView
        segments={sampleNotes.segments}
        language="th"
        initialMode="both"
        onOpenTranscript={() => {}}
      />
    ))
    expect(translationHtml).toContain("Meeting translation")
    expect(translationHtml).toContain("Original")
    expect(translationHtml).toContain("Translation")
    expect(translationHtml).toContain("Both")
    expect(translationHtml).toContain("We passed Mac smoke tests.")
    expect(translationHtml).toContain("Translation unavailable (Thai)")
    expect(translationHtml).toContain("Open transcript")

    const emptyWithNotes = renderToString(() => (
      <MeetingEmptyState
        ended
        elapsedMs={4000}
        notes={writeWireMessage(MeetingIntelligenceSchema, {
          meeting_id: "meeting_quiet",
          segments: [],
          summary: "Manual check note kept.",
          findings: [],
          proposals: [],
        })}
        onNewMeeting={() => {}}
        onAudioSources={() => {}}
      />
    ))
    expect(emptyWithNotes).toContain("MEETING ENDED · 00:04")
    expect(emptyWithNotes).toContain("No speech detected")
    expect(emptyWithNotes).toContain("Manual check note kept.")
    expect(emptyWithNotes).toContain("New meeting")
    expect(emptyWithNotes).toContain("Audio sources")
  })

  test("MeetingDefaults binds shared persistent preferences used by meeting setup", () => {
    const store = new Map<string, string>()
    const previous = Object.getOwnPropertyDescriptor(globalThis, "localStorage")
    let refuseWrites = false
    Object.defineProperty(globalThis, "localStorage", {
      configurable: true,
      value: {
        getItem: (key: string) => store.get(key) ?? null,
        setItem: (key: string, value: string) => {
          if (refuseWrites) throw new Error("storage blocked")
          store.set(key, value)
        },
      },
    })
    try {
      expect(chooseMeetingPreferences({
        source: "system-audio",
        includeMic: true,
        language: "th",
        followLive: false,
      })).toBe(true)
      expect(JSON.parse(store.get(MEETING_PREFERENCES_KEY) ?? "{}")).toEqual({
        source: "system-audio",
        includeMic: true,
        language: "th",
        followLive: false,
      })
      expect(meetingPreferences()).toEqual({
        source: "system-audio",
        includeMic: true,
        language: "th",
        followLive: false,
      })

      const defaultsHtml = renderToString(() => <MeetingDefaults />)
      expect(defaultsHtml).toContain("Meetings")
      expect(defaultsHtml).toContain("System audio")
      expect(defaultsHtml).toContain("aria-pressed=\"true\"")
      expect(defaultsHtml).toContain("checked")
      expect(defaultsHtml).toContain("selected")
      expect(defaultsHtml).toContain("Thai")

      const desk = createMeetingWorkspace({ request: async () => ({ status: "ok", value: baseSnapshot }) }, () => scope)
      const homeHtml = renderToString(() => (
        <MeetingSurface
          meeting={desk}
          connected
          generation={1}
          initialScreen="home"
          readiness={{ ready: true, enabled: true, configured: true }}
        />
      ))
      expect(homeHtml).toContain("System audio")
      expect(homeHtml).toContain("Mic on")
      expect(homeHtml).toContain("System audio and microphone")
      expect(homeHtml).toContain("Browser capture uses Meet tab")

      const liveHtml = renderToString(() => (
        <MeetingSurface
          meeting={desk}
          connected
          generation={1}
          initialScreen="live"
          snapshot={writeWireMessage(MeetingSnapshotSchema, baseSnapshot)}
          notes={sampleNotes}
        />
      ))
      expect(liveHtml).toContain("Thai")

      refuseWrites = true
      expect(chooseMeetingPreferences({
        source: "meet-tab",
        includeMic: false,
        language: "en",
        followLive: true,
      })).toBe(false)
      expect(meetingPreferences()).toEqual(DEFAULT_MEETING_PREFERENCES)

      refuseWrites = false
      expect(resetStoredMeetingPreferences()).toBe(true)
      expect(JSON.parse(store.get(MEETING_PREFERENCES_KEY) ?? "{}")).toEqual(DEFAULT_MEETING_PREFERENCES)
    } finally {
      if (previous) {
        Object.defineProperty(globalThis, "localStorage", previous)
      } else {
        delete (globalThis as { localStorage?: unknown }).localStorage
      }
    }
  })

  test("validJoin and meeting.join forward optional per-call source and include_mic", async () => {
    expect(validJoin({ meet: "abc-defg-hij", mode: "when-addressed", speaking_enabled: false, source: "meet-tab", include_mic: true })).toBe(true)
    expect(validJoin({ meet: "abc-defg-hij", mode: "when-addressed", speaking_enabled: false, source: "system-audio", include_mic: false })).toBe(true)
    const invalidSource: Parameters<typeof validJoin>[0] = { meet: "abc-defg-hij", mode: "when-addressed", speaking_enabled: false }
    Reflect.set(invalidSource, "source", "invalid")
    expect(validJoin(invalidSource)).toBe(false)

    let sentJoin: Record<string, unknown> | undefined
    const desk = createMeetingWorkspace(
      {
        request: async (_, operation, request) => {
          if (operation === "meeting.start") return { status: "ok", value: { ...baseSnapshot, phase: "ready", revision: 1 } }
          if (operation === "meeting.join") {
            sentJoin = request?.input
            return { status: "ok", value: { ...baseSnapshot, phase: "joining", revision: 2 } }
          }
          throw new Error(`unexpected ${operation}`)
        },
      },
      () => scope,
    )
    expect(
      await desk.start(
        scope,
        workspaceID,
        {},
        "",
        { meet: "abc-defg-hij", mode: "when-addressed", speaking_enabled: false, source: "system-audio", include_mic: true },
        () => {},
      ),
    ).toBe(true)
    expect(sentJoin?.source).toBe("system-audio")
    expect(sentJoin?.include_mic).toBe(true)
  })
})
