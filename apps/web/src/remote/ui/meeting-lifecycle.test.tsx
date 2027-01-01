import { describe, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import {
  advanceRecordingClock,
  createMeetingWorkspace,
  parseMeetingListResponse,
  textOf,
} from "../meeting"
import {
  MeetingIntelligenceSchema,
  MeetingSnapshotSchema,
} from "../../../../shared/src/protocol/generated/v5/ycoding/v5/meeting_pb"
import { writeWireMessage } from "../wire"
import { MeetingScreenHost } from "./meeting-jump"
import { MeetingBar } from "./meeting"
import { MeetingSurface } from "./meeting-surfaces"
import { meetingEvidence } from "./meeting-transcript"
import { MeetingEmptyState, MeetingTranslationView } from "./meeting-translation"

test("observed recording time excludes pause, silence before admission and the disconnected interval", () => {
  const waiting = advanceRecordingClock(undefined, false, 100)
  const active = advanceRecordingClock(waiting, true, 1100)
  const paused = advanceRecordingClock(active, false, 4100)
  expect(paused.elapsed).toBe(3000)
  const resumed = advanceRecordingClock(paused, true, 10100)
  const disconnected = advanceRecordingClock(resumed, false, 11100)
  expect(disconnected.elapsed).toBe(4000)
  expect(advanceRecordingClock(disconnected, true, 50100).elapsed).toBe(4000)
})

const mixedNotes = writeWireMessage(MeetingIntelligenceSchema, {
  meeting_id: "meet_live_a",
  segments: [
    { id: "gap", source: "gap", text: "Lost the crash report", start_ms: 3000 },
    { id: "chat", source: "chat", text: "Mina will share the crash report on Friday.", start_ms: 74000 },
    { id: "speech", source: "remote", text: "วันจันทร์", start_ms: 89000 },
  ],
  findings: [], proposals: [],
})

test("read-only questions quote the matching speech or chat and never use gaps or metadata as answers", () => {
  const matches = (question: string) => meetingEvidence(mixedNotes.segments, question).map(item => textOf(item.id))
  expect(matches("Who owns the crash report?")).toEqual(["chat"])
  expect(matches("วันจันทร์")).toEqual(["speech"])
  expect(matches("Lost")).toEqual([])
  expect(matches("remote")).toEqual([])
  expect(matches("Who?")).toEqual([])
})

test("single-channel translation shows output once, never as original speech or translated Meet chat", () => {
  const render = (mode: "original" | "both" | "translation") => renderToString(() => (
    <MeetingTranslationView segments={mixedNotes.segments} liveProvider="google" liveModel="gemini-4-live-translate" initialMode={mode} />
  ))
  expect(render("original")).not.toContain("วันจันทร์")
  expect(render("original")).toContain("Mina will share")
  expect(render("translation")).not.toContain("Mina will share")
  expect(render("translation")).not.toContain("Lost the crash report")
  expect(render("both").match(/วันจันทร์/g)).toHaveLength(1)
  expect(render("both")).toContain("Single-stream live translation (en)")
  expect(render("both")).not.toContain("Translation unavailable (English)")
})

test("the no-speech view distinguishes retained chat from a real speech transcript", () => {
  const chat = renderToString(() => <MeetingEmptyState notes={{ ...mixedNotes, segments: mixedNotes.segments.slice(0, 2) }} ended />)
  expect(chat).toContain("No speech detected")
  expect(chat).toContain("Mina will share")
  expect(chat).toContain("01:14")
  expect(chat).not.toContain("No transcript was created")
  const speech = renderToString(() => <MeetingEmptyState notes={mixedNotes} ended onOpenTranscript={() => {}} />)
  expect(speech).not.toContain("No speech detected")
  expect(speech).toContain("Open transcript")
})

const scopeA = { deviceID: "dev_a", generation: 1 }
const scopeB = { deviceID: "dev_a", generation: 2 }
const workspaceA = "wsp_a"
const workspaceB = "wsp_b"

const rawLiveA = {
  meeting_id: "meet_live_a",
  session_id: "ses_live_a",
  title: "Live room A",
  phase: "listening",
  mode: "when-addressed",
  revision: 4,
  muted: false,
  speaking: false,
  speaking_enabled: false,
  dropped_audio_ms: 0,
  latency_ms: 90,
  source: "meet-tab",
  include_mic: false,
  partial_transcript: "partial word in flight",
}

const liveA = writeWireMessage(MeetingSnapshotSchema, rawLiveA)

for (const [state, phase, label] of [
  ["pending", "ready", "Not recording"],
  ["denied", "ready", "declined"],
  ["unavailable", "ready", "unavailable"],
  ["silent", "listening", "No audio"],
  ["flowing", "listening", "Listening"],
  ["paused", "listening", "Paused"],
  ["lost", "reconnecting", "Audio gap"],
] as const) {
  test(`host capture ${state}: the meeting, bar and clock follow accepted samples rather than old transcript text`, async () => {
    const desk = createMeetingWorkspace({ request: async () => { throw new Error("unexpected operation") } }, () => scopeA)
    const snapshot = writeWireMessage(MeetingSnapshotSchema, {
      ...rawLiveA, phase, capture_state: state, source: "system-audio", include_mic: true,
      partial_transcript: state === "flowing" ? undefined : "stale words",
    })
    await desk.resume(scopeA, workspaceA, snapshot, () => {})
    const html = renderToString(() => <MeetingSurface meeting={desk} connected generation={1} initialScreen="live" notes={state === "flowing" ? undefined : mixedNotes} />)
    const bar = renderToString(() => <MeetingBar meeting={desk} connected generation={1} />)
    expect(html).toContain(label)
    expect(html).toContain("System audio")
    expect(html).toContain("Mic on")
    expect(html).toContain("Stop")
    expect(html).not.toContain("stale words")
    expect(html).not.toContain("Next meeting:")
    if (state === "pending") expect(html).toContain("Share on this computer")
    if (phase === "ready") expect(html).toMatch(/class="meeting-clock"[^>]*>(?:<!--[^>]*-->)*00:00</)
    expect(html.includes("meeting-live-meter")).toBe(state === "flowing")
    expect(bar.includes(">Live<")).toBe(state === "flowing")
    expect(desk.room()?.clock?.since !== undefined).toBe(state === "flowing")
    expect(bar).not.toContain("Interrupt speech")
    if (state === "denied" || state === "unavailable" || state === "lost") {
      expect(html).toContain("Retry")
      expect(bar).toContain("Retry")
    }
    if (state === "paused") expect(html).toContain("Resume")
  })
}

test("an unchanged pending offer rechecks the host without downloading the same retained transcript", async () => {
  const calls: string[] = []
  const desk = createMeetingWorkspace({ request: async (_, operation, request) => {
    calls.push(operation)
    expect(request?.workspaceID).toBe(workspaceA)
    if (operation === "meeting.snapshot") {
      expect(request?.input).toEqual({ include_transcript_channels: true })
      return { status: "ok", value: { ...rawLiveA, phase: "ready", capture_state: "pending" } }
    }
    if (operation !== "meeting.intelligence") throw new Error(`Unexpected operation ${operation}`)
    expect(request?.input).toEqual({ meeting_id: rawLiveA.meeting_id, include_transcript_channels: true })
    return { status: "ok", value: { meeting_id: rawLiveA.meeting_id, segments: [], findings: [], proposals: [] } }
  } }, () => scopeA)
  await desk.follow(scopeA, workspaceA)
  await desk.follow(scopeA, workspaceA)
  expect(calls).toEqual(["meeting.snapshot", "meeting.intelligence", "meeting.snapshot"])
  expect(desk.room()?.clock?.since).toBeUndefined()
})

test("a same-room Join replaces a pending host offer but cannot join while audio is active", async () => {
  const seen: string[] = []
  const desk = createMeetingWorkspace({ request: async (_, operation, request) => {
    seen.push(operation)
    expect(request?.workspaceID).toBe(workspaceA)
    expect(request?.input).toEqual({ meeting_id: rawLiveA.meeting_id, request_id: expect.any(String), meet: "abc-defg-hij", mode: "when-addressed", speaking_enabled: false, source: "meet-tab", include_mic: false })
    return { status: "ok", value: { ...rawLiveA, revision: 5, phase: "waiting", partial_transcript: undefined } }
  } }, () => scopeA)
  const join = () => desk.act({ operation: "meeting.join", input: { meet: "abc-defg-hij", mode: "when-addressed", speaking_enabled: false, source: "meet-tab", include_mic: false } })
  await desk.resume(scopeA, workspaceA, writeWireMessage(MeetingSnapshotSchema, { ...rawLiveA, capture_state: "flowing" }), () => {})
  expect(await join()).toBe(false)
  await desk.resume(scopeA, workspaceA, writeWireMessage(MeetingSnapshotSchema, { ...rawLiveA, phase: "ready", capture_state: "pending" }), () => {})
  expect(await join()).toBe(true)
  expect(await join()).toBe(false)
  expect(seen).toEqual(["meeting.join"])
  expect(desk.room()?.sessionID).toBe(rawLiveA.session_id)
  expect(desk.room()?.snapshot.captureState).toBeUndefined()
})

test("a stale view of the previous source cannot animate the meter in the same room", async () => {
  const current = { ...rawLiveA, revision: 7, phase: "ready", capture_state: "pending", source: "system-audio" }
  const previous = writeWireMessage(MeetingSnapshotSchema, { ...rawLiveA, revision: 6, capture_state: "flowing" })
  const desk = createMeetingWorkspace({ request: async () => { throw new Error("Unexpected operation") } }, () => scopeA)
  await desk.resume(scopeA, workspaceA, writeWireMessage(MeetingSnapshotSchema, current), () => {})
  const html = renderToString(() => <MeetingSurface meeting={desk} connected generation={1} initialScreen="live" snapshot={previous} />)
  expect(html).toContain("System audio")
  expect(html).toContain("Not recording")
  expect(html).not.toContain("meeting-live-meter")
  expect(desk.room()?.clock?.since).toBeUndefined()
})

test("a failed follow or a snapshot missing host status stops the clock and hides old audio without losing Stop", async () => {
  const calls: string[] = []
  const desk = createMeetingWorkspace({ request: async (_, operation, request) => {
    calls.push(operation)
    expect(operation).toBe("meeting.snapshot")
    expect(request?.workspaceID).toBe(workspaceA)
    if (calls.length === 1) {
      expect(request?.input).toEqual({ include_transcript_channels: true })
      return { status: "failed", error: { code: "service_unavailable", message: "Unavailable" } }
    }
    expect(request?.input).toEqual({ meeting_id: rawLiveA.meeting_id, include_transcript_channels: true })
    return { status: "ok", value: { ...rawLiveA, revision: 5 } }
  } }, () => scopeA)
  await desk.resume(scopeA, workspaceA, writeWireMessage(MeetingSnapshotSchema, { ...rawLiveA, capture_state: "flowing" }), () => {})
  expect(desk.room()?.clock?.since).toBeDefined()
  for (const read of [() => desk.follow(scopeA, workspaceA), () => desk.refresh()]) {
    await read()
    const html = renderToString(() => <MeetingSurface meeting={desk} connected generation={1} initialScreen="live" />)
    const bar = renderToString(() => <MeetingBar meeting={desk} connected generation={1} />)
    expect(html).not.toContain("meeting-live-meter")
    expect(html).not.toContain("partial word in flight")
    expect(bar).not.toContain(">Live<")
    expect(bar).toContain("Stop")
    expect(desk.room()?.clock?.since).toBeUndefined()
  }
  expect(calls).toEqual(["meeting.snapshot", "meeting.snapshot"])
})

test("a host loss supersedes an unfinished refresh and its late flowing snapshot cannot restart the meter", async () => {
  const pending = Promise.withResolvers<void>()
  const flowing = { ...rawLiveA, capture_state: "flowing" }
  const calls: string[] = []
  const desk = createMeetingWorkspace({ request: async (_, operation, request) => {
    calls.push(operation)
    expect(request?.workspaceID).toBe(workspaceA)
    if (operation === "meeting.snapshot" && request?.input?.meeting_id === rawLiveA.meeting_id) {
      await pending.promise
      return { status: "ok", value: flowing }
    }
    if (operation === "meeting.snapshot") {
      expect(request?.input).toEqual({ include_transcript_channels: true })
      return { status: "ok", value: { ...flowing, phase: "reconnecting", capture_state: "lost", revision: 5 } }
    }
    if (operation !== "meeting.intelligence") throw new Error(`Unexpected operation ${operation}`)
    expect(request?.input).toEqual({ meeting_id: rawLiveA.meeting_id, include_transcript_channels: true })
    return { status: "ok", value: { meeting_id: rawLiveA.meeting_id, segments: [], findings: [], proposals: [] } }
  } }, () => scopeA)
  await desk.resume(scopeA, workspaceA, writeWireMessage(MeetingSnapshotSchema, flowing), () => {})
  const previous = desk.refresh()
  await desk.follow(scopeA, workspaceA)
  expect(textOf(desk.room()?.snapshot.captureState)).toBe("lost")
  pending.resolve()
  await previous
  expect(textOf(desk.room()?.snapshot.captureState)).toBe("lost")
  expect(desk.room()?.clock?.since).toBeUndefined()
  expect(calls).toEqual(["meeting.snapshot", "meeting.snapshot", "meeting.intelligence"])
})

test("a current agent capture with no participant route keeps local controls and does not offer to replace its source", async () => {
  const desk = createMeetingWorkspace({ request: async () => { throw new Error("unexpected mutation") } }, () => scopeA)
  const local = writeWireMessage(MeetingSnapshotSchema, { ...rawLiveA, mode: "listen", source: undefined, include_mic: undefined, capture_state: "flowing" })
  await desk.resume(scopeA, workspaceA, local, () => {})
  const html = renderToString(() => <MeetingSurface meeting={desk} connected generation={1} initialScreen="live" />)
  expect(html).toContain("meeting-live-meter")
  expect(html).toContain("Source not reported")
  expect(html).toContain("Mic not reported")
  expect(html).toContain("Pause")
  expect(html).toContain("Stop")
  expect(html).not.toMatch(/<button[^>]*\sdisabled[^>]*>(?:<[^>]*>|\s|<!--[^>]*-->)*Pause\s*</)
  const sources = renderToString(() => <MeetingSurface meeting={desk} connected generation={1} initialScreen="sources" />)
  for (const page of [html, sources]) {
    expect(page).not.toContain("Share on this computer")
    expect(page).not.toContain("Add Meet link")
    expect(page).not.toContain("meeting-source-option")
    expect(page).not.toContain("meeting-chip--active")
    expect(page).not.toContain("Next meeting:")
  }
  expect(sources).toContain("Return to meeting")
  expect(await desk.act({ operation: "meeting.join", input: { meet: "abc-defg-hij", mode: "listen", speaking_enabled: false } })).toBe(false)
  expect(await desk.act({ operation: "meeting.control", input: { action: "capture", capture_source: "meet-tab", include_mic: false } })).toBe(false)
  expect(desk.error()).toContain("cannot switch")
})

test("switching away from a flowing source freezes the clock before the reply and stale reads cannot restore the old recording", async () => {
  const calls: string[] = []
  const reply = Promise.withResolvers<void>()
  const desk = createMeetingWorkspace({ request: async (_, operation, request) => {
    calls.push(operation)
    expect(request?.workspaceID).toBe(workspaceA)
    if (operation === "meeting.control") {
      expect(request?.input).toEqual({ request_id: expect.any(String), meeting_id: rawLiveA.meeting_id, action: "capture", capture_source: "system-audio", include_mic: false })
      await reply.promise
      return { status: "ok", value: { ...rawLiveA, source: "system-audio", phase: "ready", capture_state: "pending", revision: 5 } }
    }
    if (operation !== "meeting.snapshot") throw new Error(`Unexpected operation ${operation}`)
    expect(request?.input).toEqual({ meeting_id: rawLiveA.meeting_id, include_transcript_channels: true })
    return { status: "ok", value: { ...rawLiveA, capture_state: "flowing" } }
  } }, () => scopeA)
  await desk.resume(scopeA, workspaceA, writeWireMessage(MeetingSnapshotSchema, { ...rawLiveA, capture_state: "flowing" }), () => {})
  const view = () => renderToString(() => <MeetingSurface meeting={desk} connected generation={1} initialScreen="live" />)
  expect(view()).toContain("meeting-live-meter")
  const switched = desk.act({ operation: "meeting.control", input: { action: "capture", capture_source: "system-audio", include_mic: false } })
  expect(view()).not.toContain("meeting-live-meter")
  expect(desk.room()?.clock?.since).toBeUndefined()
  reply.resolve()
  expect(await switched).toBe(true)
  await desk.refresh()
  expect(view()).toContain("System audio")
  expect(view()).toContain("Not recording")
  expect(view()).not.toContain("meeting-live-meter")
  expect(calls).toEqual(["meeting.control", "meeting.snapshot"])
})

test("meeting shortcuts return to a bound participant without starting another capture and source choices describe the next call", () => {
  const desk = createMeetingWorkspace({ request: async () => { throw new Error("unexpected request") } }, () => scopeA)
  const html = renderToString(() => <MeetingSurface meeting={desk} connected generation={1} initialScreen="sources"
    snapshot={writeWireMessage(MeetingSnapshotSchema, { ...rawLiveA, source: "system-audio", include_mic: true })} />)
  expect(html).toContain("Return to meeting")
  expect(html).not.toContain("Start recording")
  expect(html).toContain("Current source: System audio · Mic on")
  expect(html).toContain("next meeting")
  expect(html).toContain("macOS 14.2")
  const unknown = renderToString(() => <MeetingSurface meeting={desk} connected generation={1} initialScreen="live"
    snapshot={writeWireMessage(MeetingSnapshotSchema, { ...rawLiveA, source: undefined, include_mic: undefined })} />)
  expect(unknown).toContain("Source not reported")
  expect(unknown).toContain("Mic not reported")
})

test("the channel switch shows the recorded pair, language and route without attributing the fallback text to either side", () => {
  const details = { provider: "google", model: "pair-model", original_text: "Launch on Monday", translated_text: "เปิดตัววันจันทร์", target_language: "th" }
  const render = (initialMode: "original" | "translation" | "both", overrides: Record<string, unknown> = {}) => {
    const notes = writeWireMessage(MeetingIntelligenceSchema, {
      meeting_id: "meet_live_a", findings: [], proposals: [],
      segments: [{ id: "seg1", source: "remote", text: "Fallback only", ...details, ...overrides }],
    })
    return renderToString(() => <MeetingTranslationView segments={notes.segments} language="en" initialMode={initialMode} />)
  }
  expect(render("original")).toContain("Launch on Monday")
  expect(render("original")).not.toContain("เปิดตัววันจันทร์")
  expect(render("translation")).not.toContain("Launch on Monday")
  expect(render("translation")).toContain("เปิดตัววันจันทร์")
  const both = render("both")
  expect(both).toContain('lang="th"')
  expect(both).toContain("google / pair-model")
  expect(both).toContain("Launch on Monday")
  expect(both).toContain("เปิดตัววันจันทร์")
  expect(both).not.toContain("Fallback only")
  expect(render("original", { original_text: undefined })).not.toContain("Fallback only")
  expect(render("translation", { translated_text: undefined })).not.toContain("Fallback only")
  expect(render("translation", { source: "gap" })).not.toContain("เปิดตัววันจันทร์")
})

test("the partial row has its final ID and start time and a late partial never duplicates the final line", () => {
  const desk = createMeetingWorkspace({ request: async () => { throw new Error("No mutation") } }, () => scopeA)
  const render = (final: boolean, id = "item1") => {
    const snapshot = writeWireMessage(MeetingSnapshotSchema, { ...rawLiveA, partial_segment_id: id, partial_start_ms: 78000 })
    const notes = writeWireMessage(MeetingIntelligenceSchema, {
      meeting_id: rawLiveA.meeting_id, findings: [], proposals: [],
      segments: final ? [{ id: "item1", text: "Final words", start_ms: 78000, source: "remote" }] : [],
    })
    return renderToString(() => <MeetingSurface meeting={desk} connected generation={1} initialScreen="live" snapshot={snapshot} notes={notes} />)
  }
  const pending = render(false)
  expect(pending).toContain('data-segment="item1"')
  expect(pending).toContain('data-start-ms="78000"')
  expect(pending).toContain("01:18")
  expect(pending).toContain("partial word in flight")
  expect(pending).not.toContain("Bookmark this line")
  const final = render(true)
  expect(final.match(/data-segment="item1"/g)).toHaveLength(1)
  expect(final).toContain("Final words")
  expect(final).not.toContain("partial word in flight")
  expect(final).toContain("Bookmark this line")
  expect(render(true, "item2")).toContain("partial word in flight")
})

test("channel read options stay off writes and refreshed text inherits only its own segment and source", async () => {
  const channel = { provider: "google", model: "paired", original_text: "Original", translated_text: "บันทึก", target_language: "th" }
  const segment = { id: "s1", source: "remote", text: "Original" }
  const feeds = [{ ...segment, ...channel }, segment, { ...segment, source: "microphone" }, { ...segment, id: "s2" }]
  let count = 0
  const desk = createMeetingWorkspace({ request: async (_, operation, request) => {
    if (operation === "meeting.start") {
      expect(request?.input).toEqual({ request_id: expect.any(String) })
      return { status: "ok", value: rawLiveA }
    }
    expect(request?.input).toEqual({ meeting_id: rawLiveA.meeting_id, include_transcript_channels: true })
    if (operation === "meeting.snapshot") return { status: "ok", value: { ...rawLiveA, revision: 5 + count } }
    if (operation !== "meeting.intelligence") throw new Error(`Unexpected operation ${operation}`)
    return { status: "ok", value: { meeting_id: rawLiveA.meeting_id, segments: [feeds[count++]], findings: [], proposals: [] } }
  } }, () => scopeA)
  expect(await desk.start(scopeA, workspaceA, {}, "", undefined, () => {})).toBe(true)
  for (const expected of ["บันทึก", "บันทึก", undefined, undefined]) {
    await desk.refresh(true)
    expect(desk.readError()).toBe("")
    expect(textOf(desk.room()?.notes?.segments[0]?.translatedText)).toBe(expected)
  }
  expect(count).toBe(4)
})

test("mismatched contract omits voice route and transcript channel opt-ins on meeting reads", async () => {
  const seen: Array<{ operation: string; input: unknown }> = []
  const desk = createMeetingWorkspace(
    {
      hasMatchingContract: () => false,
      request: async (_, operation, request) => {
        seen.push({ operation, input: request?.input })
        if (operation === "meeting.capabilities") return { status: "ok", value: { enabled: true, configured: true, providers: ["openai"] } }
        if (operation === "meeting.start" || operation === "meeting.snapshot") return { status: "ok", value: rawLiveA }
        if (operation === "meeting.intelligence") return { status: "ok", value: { meeting_id: rawLiveA.meeting_id, segments: [], findings: [], proposals: [] } }
        throw new Error(`Unexpected operation ${operation}`)
      },
    },
    () => scopeA,
  )
  await desk.inspect(scopeA, workspaceA)
  expect(await desk.start(scopeA, workspaceA, {}, "", undefined, () => {})).toBe(true)
  await desk.refresh(true)
  await desk.openRecent(scopeA, workspaceA, { id: rawLiveA.meeting_id, title: "Past", sessionID: rawLiveA.session_id, status: "ended", createdAt: "2026-12-20T00:00:00Z", updatedAt: "2026-12-20T00:01:00Z" })
  expect(seen).toEqual([
    { operation: "meeting.capabilities", input: undefined },
    { operation: "meeting.snapshot", input: undefined },
    { operation: "meeting.start", input: { request_id: expect.any(String) } },
    { operation: "meeting.snapshot", input: { meeting_id: rawLiveA.meeting_id } },
    { operation: "meeting.intelligence", input: { meeting_id: rawLiveA.meeting_id } },
    { operation: "meeting.intelligence", input: { meeting_id: rawLiveA.meeting_id } },
  ])
})

const pausedWithStalePartial = writeWireMessage(MeetingSnapshotSchema, {
  ...rawLiveA,
  revision: 5,
  muted: true,
  reason: "Paused",
  partial_transcript: "stale partial after pause",
})

const lostWithStalePartial = writeWireMessage(MeetingSnapshotSchema, {
  ...rawLiveA,
  revision: 6,
  phase: "reconnecting",
  reason: "Audio source disconnected",
  partial_transcript: "stale partial after disconnect",
})

const endedWithStalePartial = writeWireMessage(MeetingSnapshotSchema, {
  ...rawLiveA,
  revision: 7,
  phase: "left",
  muted: true,
  partial_transcript: "stale partial after stop",
})

const liveNotesA = writeWireMessage(MeetingIntelligenceSchema, {
  meeting_id: "meet_live_a",
  summary: "Live summary A.",
  segments: [
    { id: "seg-1", text: "First line in room A.", source: "remote", start_ms: 10_000, end_ms: 13_000 },
    { id: "seg-1", text: "Duplicate replayed line.", source: "remote", start_ms: 10_000, end_ms: 13_000 },
    { id: "seg-2", text: "Second line after resume.", source: "microphone", start_ms: 25_000, end_ms: 29_000 },
  ],
  findings: [],
  proposals: [],
})

const oldNotesB = writeWireMessage(MeetingIntelligenceSchema, {
  meeting_id: "meet_old_b",
  summary: "Archived recap B.",
  segments: [
    { id: "seg-old-1", text: "Only belongs to archived meeting B.", source: "remote", start_ms: 60_000, end_ms: 64_000 },
  ],
  findings: [],
  proposals: [],
})

const silentPlanNotes = writeWireMessage(MeetingIntelligenceSchema, {
  meeting_id: "meet_silent",
  plan: "1. Re-check Meet tab audio sharing.",
  segments: [],
  findings: [],
  proposals: [],
})

const emptyNotes = writeWireMessage(MeetingIntelligenceSchema, {
  meeting_id: "meet_silent",
  segments: [],
  findings: [],
  proposals: [],
})

describe("Web meetings #23–27, 113–114 lifecycle, reconnect, errors and isolation", () => {
  test("ignores late rename completion and errors after connection change or clear", async () => {
    const delayed = Promise.withResolvers<void>()
    let activeScope = scopeA
    const desk = createMeetingWorkspace({
      request: async (_, operation) => {
        if (operation === "meeting.start") return { status: "ok", value: rawLiveA }
        if (operation === "meeting.rename") {
          await delayed.promise
          return { status: "failed", error: { code: "service_unavailable", message: "Stale rename failure." } }
        }
        throw new Error(`unexpected ${operation}`)
      },
    }, () => activeScope)

    expect(await desk.start(scopeA, workspaceA, {}, "", undefined, () => {})).toBe(true)
    const renamePromise = desk.rename(scopeA, workspaceA, "meet_live_a", "New title")
    activeScope = scopeB
    desk.clear()
    delayed.resolve()
    expect(await renamePromise).toBeUndefined()
    expect(desk.error()).toBe("")
  })

  test("refuses rename when scope does not match active connection", async () => {
    const calls: string[] = []
    const desk = createMeetingWorkspace({
      request: async (_, operation) => {
        calls.push(operation)
        throw new Error(`unexpected ${operation}`)
      },
    }, () => scopeB)

    expect(await desk.rename(scopeA, workspaceA, "meet_live_a", "Should not send")).toBeUndefined()
    expect(calls).toEqual([])
  })

  test("starting or resuming a room clears any stale reopened historical recap", async () => {
    const list = parseMeetingListResponse([{
      meeting_id: "meet_old_b",
      session_id: "ses_old_b",
      title: "Old archived call",
      status: "stopped",
      created_at: "2026-12-18T10:00:00Z",
      updated_at: "2026-12-18T10:15:00Z",
      elapsed_ms: 4_000,
    }])
    const desk = createMeetingWorkspace({
      request: async (_, operation) => {
        if (operation === "meeting.list") return { status: "ok", value: [{
          meeting_id: "meet_old_b",
          session_id: "ses_old_b",
          title: "Old archived call",
          status: "stopped",
          created_at: "2026-12-18T10:00:00Z",
          updated_at: "2026-12-18T10:15:00Z",
          elapsed_ms: 4_000,
        }] }
        if (operation === "meeting.intelligence") return { status: "ok", value: {
          meeting_id: "meet_old_b",
          summary: "Archived recap B.",
          segments: [],
          findings: [],
          proposals: [],
        } }
        if (operation === "meeting.start") return { status: "ok", value: rawLiveA }
        throw new Error(`unexpected ${operation}`)
      },
    }, () => scopeA)

    await desk.listRecent(scopeA, workspaceA)
    expect(await desk.openRecent(scopeA, workspaceA, list[0]!)).toBe(true)
    expect(desk.reopened()?.item.id).toBe("meet_old_b")

    expect(await desk.start(scopeA, workspaceA, {}, "", undefined, () => {})).toBe(true)
    expect(desk.reopened()).toBeUndefined()
  })

  test("retry preserves the same room, never replays a join and waits for fresh audio before restarting the meter", async () => {
    const requests: string[] = []
    const snapshot = { ...rawLiveA, partial_transcript: undefined }
    const desk = createMeetingWorkspace({ request: async (_, operation, request) => {
      requests.push(operation)
      if (operation === "meeting.snapshot") return { status: "ok", value: snapshot }
      if (operation === "meeting.intelligence") return { status: "ok", value: {
        meeting_id: "meet_live_a", segments: [
          { id: "seg-1", source: "remote", text: "First line in room A." },
          { id: "seg-1", source: "remote", text: "First line in room A." },
        ], findings: [], proposals: [],
      } }
      if (operation !== "meeting.control" || request?.input?.action !== "retry" || request.input.meeting_id !== "meet_live_a") throw new Error("unexpected meeting request")
      return { status: "ok", value: { ...snapshot, revision: 6, phase: "reconnecting" } }
    } }, () => scopeA)
    const render = () => renderToString(() => <MeetingSurface meeting={desk} connected generation={1} initialScreen="disconnected" />)
    const lost = writeWireMessage(MeetingSnapshotSchema, { ...snapshot, phase: "reconnecting", reason: "Track lost" })
    await desk.resume(scopeA, workspaceA, lost, () => {})
    snapshot.phase = "reconnecting"
    await desk.refresh(true)
    expect(render()).toContain("Audio gap")
    expect(render()).toContain("Stop")
    const request = desk.act({ operation: "meeting.control", input: { action: "retry" } })
    expect(await desk.act({ operation: "meeting.control", input: { action: "retry" } })).toBe(false)
    expect(await request).toBe(true)
    snapshot.phase = "listening"
    snapshot.revision = 7
    await desk.refresh(true)
    expect(render().match(/First line in room A/g)).toHaveLength(1)
    expect(render()).not.toContain("meeting-meter--moving")
    expect(requests).toEqual(["meeting.snapshot", "meeting.intelligence", "meeting.control", "meeting.snapshot", "meeting.intelligence"])
  })

  test("MeetingScreenHost isolates activeRoom by workspaceID and surfaces reopened elapsedMs", async () => {
    const desk = createMeetingWorkspace({
      request: async (_, operation) => {
        if (operation === "meeting.start") return { status: "ok", value: rawLiveA }
        throw new Error(`unexpected ${operation}`)
      },
    }, () => scopeA)

    expect(await desk.start(scopeA, workspaceA, {}, "", undefined, () => {})).toBe(true)
    const inWorkspaceA = renderToString(() => (
      <MeetingScreenHost
        meeting={desk}
        connected
        deviceID={scopeA.deviceID}
        generation={scopeA.generation}
        workspaceID={workspaceA}
        initialScreen="live"
      />
    ))
    expect(inWorkspaceA).toContain("Live room A")

    const inWorkspaceB = renderToString(() => (
      <MeetingScreenHost
        meeting={desk}
        connected
        deviceID={scopeA.deviceID}
        generation={scopeA.generation}
        workspaceID={workspaceB}
        initialScreen="live"
      />
    ))
    expect(inWorkspaceB).not.toContain("Live room A")
    expect(inWorkspaceB).toContain("No active meeting")
  })

  test("MeetingSurface never mixes reopened notes with a different active room snapshot", async () => {
    const desk = createMeetingWorkspace({
      request: async (_, operation) => {
        if (operation === "meeting.start") return { status: "ok", value: rawLiveA }
        throw new Error(`unexpected ${operation}`)
      },
    }, () => scopeA)
    expect(await desk.start(scopeA, workspaceA, {}, "", undefined, () => {})).toBe(true)

    const reopenedRecap = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="recap"
        titleOverride="Archived recap B"
        notes={oldNotesB}
        elapsedMs={4_000}
      />
    ))
    expect(reopenedRecap).toContain("Archived recap B.")
    expect(reopenedRecap).toContain("Only belongs to archived meeting B.")
    expect(reopenedRecap).not.toContain("Live room A")
    expect(reopenedRecap).not.toContain("partial word in flight")

    const mismatchedPair = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="live"
        snapshot={liveA}
        notes={oldNotesB}
      />
    ))
    expect(mismatchedPair).not.toContain("Only belongs to archived meeting B.")
  })

  test("hides partial transcript while paused, disconnected, or ended, and dedupes replayed segment IDs", () => {
    const desk = createMeetingWorkspace({ request: async () => ({ status: "ok", value: rawLiveA }) }, () => scopeA)

    const liveHtml = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="live"
        snapshot={liveA}
        notes={liveNotesA}
      />
    ))
    expect(liveHtml).toContain("partial word in flight")
    expect(liveHtml.match(/data-segment="seg-1"/g)?.length).toBe(1)
    expect(liveHtml).toContain("First line in room A.")
    expect(liveHtml).not.toContain("Duplicate replayed line.")
    expect(liveHtml).toContain("Second line after resume.")

    const pausedHtml = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="paused"
        snapshot={pausedWithStalePartial}
        notes={liveNotesA}
      />
    ))
    expect(pausedHtml).not.toContain("stale partial after pause")
    expect(pausedHtml).toContain("Paused")
    expect(pausedHtml).toContain("Resume")
    expect(pausedHtml).toContain("Stop")

    const lostHtml = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="disconnected"
        snapshot={lostWithStalePartial}
        notes={liveNotesA}
      />
    ))
    expect(lostHtml).not.toContain("stale partial after disconnect")
    expect(lostHtml).toContain("Retry")
    expect(lostHtml).toContain("Stop")

    const recapHtml = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="recap"
        snapshot={endedWithStalePartial}
        notes={liveNotesA}
      />
    ))
    expect(recapHtml).not.toContain("stale partial after stop")
  })

  test("shows readError with Refresh recovery on live/recap/translation without falsely claiming no speech", async () => {
    let notesOk = false
    const desk = createMeetingWorkspace({
      request: async (_, operation) => {
        if (operation === "meeting.start") return { status: "ok", value: rawLiveA }
        if (operation === "meeting.snapshot") return { status: "ok", value: { ...rawLiveA, revision: 5, phase: "left", muted: true } }
        if (operation === "meeting.intelligence") {
          if (!notesOk) return { status: "failed", error: { code: "service_unavailable", message: "Notes finalization interrupted." } }
          return { status: "ok", value: { meeting_id: "meet_live_a", summary: "Recovered.", segments: [], findings: [], proposals: [] } }
        }
        throw new Error(`unexpected ${operation}`)
      },
    }, () => scopeA)

    expect(await desk.start(scopeA, workspaceA, {}, "", undefined, () => {})).toBe(true)
    await desk.refresh(true)
    expect(desk.readError()).toContain("Notes finalization interrupted.")

    const recapErrHtml = renderToString(() => (
      <MeetingSurface meeting={desk} connected generation={1} initialScreen="recap" />
    ))
    expect(recapErrHtml).toContain("Notes finalization interrupted.")
    expect(recapErrHtml).toContain("Refresh")
    expect(recapErrHtml).not.toContain("No speech detected")

    const emptyErrHtml = renderToString(() => (
      <MeetingSurface meeting={desk} connected generation={1} initialScreen="empty" />
    ))
    expect(emptyErrHtml).toContain("Notes finalization interrupted.")
    expect(emptyErrHtml).toContain("Refresh")
    expect(emptyErrHtml).not.toContain("No speech detected")

    const liveErrHtml = renderToString(() => (
      <MeetingSurface meeting={desk} connected generation={1} initialScreen="live" />
    ))
    expect(liveErrHtml).toContain("Notes finalization interrupted.")
    expect(liveErrHtml).toContain("Refresh")

    const trErrHtml = renderToString(() => (
      <MeetingSurface meeting={desk} connected generation={1} initialScreen="translation" />
    ))
    expect(trErrHtml).toContain("Notes finalization interrupted.")
    expect(trErrHtml).toContain("Refresh")

    notesOk = true
    await desk.refresh(true)
    expect(desk.readError()).toBe("")
    expect(textOf(desk.room()?.notes?.summary)).toBe("Recovered.")
  })

  test("MeetingEmptyState (#114) keeps plan notes and respects ended vs in-progress status", () => {
    const endedPlanHtml = renderToString(() => (
      <MeetingEmptyState
        ended
        elapsedMs={4_000}
        notes={silentPlanNotes}
        onNewMeeting={() => {}}
        onAudioSources={() => {}}
      />
    ))
    expect(endedPlanHtml).toContain("MEETING ENDED · 00:04")
    expect(endedPlanHtml).toContain("1. Re-check Meet tab audio sharing.")

    const activeEmptyHtml = renderToString(() => (
      <MeetingEmptyState
        ended={false}
        elapsedMs={0}
        notes={emptyNotes}
        onNewMeeting={() => {}}
        onAudioSources={() => {}}
      />
    ))
    expect(activeEmptyHtml).not.toContain("MEETING ENDED")
    expect(activeEmptyHtml).toContain("No speech captured yet")
  })

  test("MeetingSurface recap (#27) shows recorded elapsedMs for reopened no-speech meetings and honest live empty recap", () => {
    const desk = createMeetingWorkspace({ request: async () => ({ status: "ok", value: rawLiveA }) }, () => scopeA)
    const reopenedSilent = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="recap"
        titleOverride="Silent check"
        historyStatus="stopped"
        notes={emptyNotes}
        elapsedMs={4_000}
      />
    ))
    expect(reopenedSilent).toContain("00:04")
    expect(reopenedSilent).toContain("No speech detected")

    const activeSilentRecap = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="recap"
        snapshot={liveA}
        notes={writeWireMessage(MeetingIntelligenceSchema, { meeting_id: "meet_live_a", segments: [], findings: [], proposals: [] })}
      />
    ))
    expect(activeSilentRecap).not.toContain("MEETING ENDED")
    expect(activeSilentRecap).toContain("No speech captured yet")
  })

  for (const screen of ["empty", "recap"] as const) {
    test(`a ${screen} with retained notes needs the matching final state before it can conclude silence`, () => {
      const desk = createMeetingWorkspace({ request: async () => { throw new Error("Unexpected request") } }, () => scopeA)
      const reopen = (status?: string) => renderToString(() => (
        <MeetingSurface meeting={desk} connected generation={1} initialScreen={screen} notes={emptyNotes} historyStatus={status} elapsedMs={4_000} />
      ))
      for (const status of [undefined, "recording", "stopping", "interrupted", "unknown"]) {
        expect(reopen(status)).not.toMatch(/MEETING ENDED|No speech detected|No transcript was created/)
      }
      expect(reopen("stopped")).toContain("No speech detected")
      const mismatched = renderToString(() => <MeetingSurface meeting={desk} connected generation={1} initialScreen={screen}
        snapshot={writeWireMessage(MeetingSnapshotSchema, { ...rawLiveA, phase: "left", meeting_id: "unrelated" })} notes={emptyNotes} />)
      expect(mismatched).not.toMatch(/No speech detected|No transcript was created/)
    })
  }

  test("MeetingTranslationView (#113) wires tabpanel ARIA and displays single-stream gemini-4-live-translate output truthfully", () => {
    const trHtml = renderToString(() => (
      <MeetingTranslationView
        segments={liveNotesA.segments.slice(0, 1)}
        language="th"
        targetLanguageCode="th"
        liveProvider="google"
        liveModel="gemini-4-live-translate"
        initialMode="translation"
        ended
        onOpenTranscript={() => {}}
      />
    ))
    expect(trHtml).toContain('role="tablist"')
    expect(trHtml).toContain('role="tabpanel"')
    expect(trHtml).toContain("aria-controls=")
    expect(trHtml).toContain("aria-labelledby=")
    expect(trHtml).toContain("gemini-4-live-translate")
    expect(trHtml).toContain("single-stream output to th")
    expect(trHtml).toContain("First line in room A.")
    expect(trHtml).not.toContain("Translation unavailable (Thai)")
  })
})

describe("a meeting this window did not start", () => {
  const running = (id: string, session: string, phase: string, revision = 2) => ({ ...rawLiveA, meeting_id: id, session_id: session, phase, revision })
  const spoken = (id: string, ...words: string[]) => ({ meeting_id: id, segments: words.map((text, index) => ({ id: `seg_${index}`, source: "remote", text, start_ms: index * 1000 })), findings: [], proposals: [] })
  const desk = () => {
    const here: { current: Record<string, unknown>, notes: unknown, offline: boolean, scope: typeof scopeA } = { current: { phase: "idle" }, notes: undefined, offline: false, scope: scopeA }
    const seen: string[] = []
    const workspace = createMeetingWorkspace({ hasMatchingContract: () => false, request: async (_, operation, request) => {
      seen.push(`${operation}:${request?.workspaceID}`)
      if (here.offline) return { status: "failed", message: "Connection lost" } as never
      if (operation === "meeting.snapshot") return { status: "ok", value: request?.workspaceID === workspaceA ? here.current : { ...rawLiveA, meeting_id: "", session_id: "", phase: "idle" } } as never
      if (operation === "meeting.intelligence") return { status: "ok", value: here.notes } as never
      if (operation === "meeting.control" && request?.input?.meeting_id === "8b1c" && ["retry", "pause", "resume"].includes(String(request.input.action))) return { status: "ok", value: here.current } as never
      if (operation === "meeting.leave" && request?.input?.meeting_id === "8b1c") return { status: "ok", value: { ...here.current, phase: "left" } } as never
      throw new Error(`Unexpected operation ${operation}`)
    } }, () => here.scope)
    const heard = () => workspace.room()?.notes?.segments.map(item => textOf(item.text))
    return { workspace, seen, here, heard }
  }
  const nothing = { ...rawLiveA, meeting_id: "", session_id: "", phase: "idle" }

  test("the running meeting shows with its private Session and the transcript so far, and keeps up", async () => {
    const { workspace, here, heard } = desk()
    here.current = running("meet_agent", "ses_agent", "listening")
    here.notes = spoken("meet_agent", "ship on Friday")
    await workspace.follow(scopeA, workspaceA)
    expect(workspace.room()?.meetingID).toBe("meet_agent")
    expect(workspace.room()?.sessionID).toBe("ses_agent")
    expect(workspace.verified()).toBe(true)
    expect(heard()).toEqual(["ship on Friday"])
    here.current = running("meet_agent", "ses_agent", "listening", 3)
    here.notes = spoken("meet_agent", "ship on Friday", "who writes the notes")
    await workspace.follow(scopeA, workspaceA)
    expect(heard()).toEqual(["ship on Friday", "who writes the notes"])
  })

  test("a meeting that starts after the page opened appears, and nothing shows before it", async () => {
    const { workspace, here } = desk()
    here.current = nothing
    await workspace.follow(scopeA, workspaceA)
    expect(workspace.room()).toBeUndefined()
    here.current = running("meet_late", "ses_late", "listening")
    here.notes = spoken("meet_late")
    await workspace.follow(scopeA, workspaceA)
    expect(workspace.room()?.meetingID).toBe("meet_late")
  })

  test("a finished meeting stops showing as running and the next one takes its place", async () => {
    const { workspace, here } = desk()
    here.current = running("meet_first", "ses_first", "listening")
    here.notes = spoken("meet_first", "bye")
    await workspace.follow(scopeA, workspaceA)
    here.current = running("meet_first", "ses_first", "left", 3)
    await workspace.follow(scopeA, workspaceA)
    expect(textOf(workspace.room()!.snapshot.phase)).toBe("left")
    here.current = running("meet_next", "ses_next", "listening")
    here.notes = spoken("meet_next")
    await workspace.follow(scopeA, workspaceA)
    expect(workspace.room()?.meetingID).toBe("meet_next")
    here.current = nothing
    await workspace.follow(scopeA, workspaceA)
    expect(textOf(workspace.room()!.snapshot.phase)).toBe("left")
  })

  test("a new connection shows the meeting again, and a failed read keeps what is shown without an error", async () => {
    const { workspace, here, heard } = desk()
    here.current = running("meet_a", "ses_a", "listening")
    here.notes = spoken("meet_a", "one")
    await workspace.follow(scopeA, workspaceA)
    here.offline = true
    await workspace.follow(scopeA, workspaceA)
    expect(workspace.room()?.meetingID).toBe("meet_a")
    expect(workspace.error()).toBeFalsy()
    here.offline = false
    here.scope = scopeB
    here.current = running("meet_a", "ses_a", "listening", 4)
    here.notes = spoken("meet_a", "one", "two")
    await workspace.follow(scopeB, workspaceA)
    expect(workspace.room()?.scope).toEqual(scopeB)
    expect(heard()).toEqual(["one", "two"])
    expect(workspace.verified()).toBe(true)
  })

  test("a meeting running in another workspace stays when this one has none", async () => {
    const { workspace, here } = desk()
    here.current = running("meet_a", "ses_a", "listening")
    here.notes = spoken("meet_a")
    await workspace.follow(scopeA, workspaceA)
    await workspace.follow(scopeA, "wsp_other")
    expect(workspace.room()?.meetingID).toBe("meet_a")
    expect(workspace.room()?.workspaceID).toBe(workspaceA)
  })

  const capture = (phase: string, revision: number) => ({ meeting_id: "8b1c", session_id: "ses_analysis", title: "Made-up release meeting", phase, mode: "listen", muted: false, speaking_enabled: false, speaking: false, dropped_audio_ms: 0, revision })

  const controls = async (phase: string, reason?: string, muted = false) => {
    const { workspace, here, heard } = desk()
    here.current = { ...capture(phase, 1798274000000), muted, ...(reason === undefined ? {} : { reason }) }
    here.notes = spoken("8b1c", "ship on Friday")
    await workspace.follow(scopeA, workspaceA)
    const html = renderToString(() => <MeetingSurface meeting={workspace} connected generation={1} workspaceID={workspaceA} initialScreen="live" />)
    expect(html).not.toMatch(/<button[^>]*\sdisabled[^>]*>(?:<[^>]*>|\s|<!--[^>]*-->)*(Pause|Resume|Retry)\s*</)
    return { heard: heard(), buttons: ["Pause", "Resume", "Retry", "Stop", "Mute", "Interrupt speech"].filter(name => new RegExp(`>(?:<[^>]*>|\\s|<!--[^>]*-->)*${name}\\s*<`).test(html)) }
  }

  test("a meeting the agent started offers Pause and Stop with its transcript", async () => {
    expect(await controls("listening")).toEqual({ heard: ["ship on Friday"], buttons: ["Pause", "Stop"] })
  })

  test("an armed or paused meeting the agent started can be paused or resumed and stopped", async () => {
    expect(await controls("ready")).toEqual({ heard: ["ship on Friday"], buttons: ["Pause", "Stop"] })
    expect(await controls("listening", "Paused", true)).toEqual({ heard: ["ship on Friday"], buttons: ["Resume", "Stop"] })
  })

  test("a paused or armed meeting the agent started accepts pause and resume", async () => {
    const { workspace, here } = desk()
    here.current = capture("ready", 1798274000000)
    here.notes = spoken("8b1c", "ship on Friday")
    await workspace.follow(scopeA, workspaceA)
    here.current = { ...capture("ready", 1798274000001), muted: true, reason: "Paused" }
    expect(await workspace.act({ operation: "meeting.control", input: { action: "pause" } })).toBe(true)
    expect(textOf(workspace.room()!.snapshot.reason)).toBe("Paused")
    here.current = capture("ready", 1798274000002)
    expect(await workspace.act({ operation: "meeting.control", input: { action: "resume" } })).toBe(true)
    expect(textOf(workspace.room()!.snapshot.reason)).toBeUndefined()
  })

  test("Retry re-arms the same meeting, and Stop gets the final recap without a stale snapshot lookup", async () => {
    const { workspace, here, heard, seen } = desk()
    here.current = capture("reconnecting", 1798274000000)
    here.notes = spoken("8b1c", "prior words")
    await workspace.follow(scopeA, workspaceA)
    expect(seen).toEqual([`meeting.snapshot:${workspaceA}`, `meeting.intelligence:${workspaceA}`])
    expect(await workspace.act({ operation: "meeting.control", input: { action: "pause" } })).toBe(false)
    here.current = capture("ready", 1798274000001)
    expect(await workspace.act({ operation: "meeting.control", input: { action: "retry" } })).toBe(true)
    expect(workspace.room()?.meetingID).toBe("8b1c")
    expect(heard()).toEqual(["prior words"])
    expect(await workspace.act({ operation: "meeting.leave" })).toBe(true)
    here.current = nothing
    here.notes = spoken("8b1c", "prior words", "last words")
    await workspace.refresh(true)
    expect(heard()).toEqual(["prior words", "last words"])
    expect(seen.slice(-2)).toEqual([`meeting.leave:${workspaceA}`, `meeting.intelligence:${workspaceA}`])
  })

  test("an armed meeting the agent started offers the way back to it, not a second recording", async () => {
    const { workspace, here } = desk()
    here.current = capture("ready", 1798274000000)
    here.notes = spoken("8b1c", "ship on Friday")
    await workspace.follow(scopeA, workspaceA)
    const html = renderToString(() => <MeetingSurface meeting={workspace} connected generation={1} workspaceID={workspaceA} initialScreen="sources" />)
    expect(html).toContain("Return to meeting")
    expect(html).not.toContain("Start recording")
  })

  test("a meeting the agent started whose audio source was lost offers Retry and Stop, keeping what was heard", async () => {
    expect(await controls("reconnecting", "Capture was interrupted")).toEqual({ heard: ["ship on Friday"], buttons: ["Retry", "Stop"] })
  })

  test("a meeting the agent started that ends elsewhere stops showing as running and keeps its transcript", async () => {
    const { workspace, here, heard } = desk()
    here.current = capture("listening", 1798274000000)
    here.notes = spoken("8b1c", "ship on Friday")
    await workspace.follow(scopeA, workspaceA)
    here.current = nothing
    await workspace.follow(scopeA, workspaceA)
    expect(textOf(workspace.room()!.snapshot.phase)).toBe("left")
    expect(heard()).toEqual(["ship on Friday"])
  })
})
