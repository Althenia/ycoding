import { describe, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { createMeetingWorkspace } from "../meeting"
import {
  MeetingIntelligenceSchema,
  MeetingSnapshotSchema,
} from "../../../../shared/src/protocol/generated/v5/ycoding/v5/meeting_pb"
import { writeWireMessage } from "../wire"
import { MeetingSurface } from "./meeting-surfaces"
import { MeetingEmptyState, MeetingTranslationView } from "./meeting-translation"

const scope = { deviceID: "dev_v3", generation: 1 }

const rawListeningSnapshot = {
  meeting_id: "meet_v3",
  session_id: "ses_v3",
  title: "Release planning",
  phase: "listening",
  mode: "when-addressed",
  revision: 4,
  muted: false,
  speaking: false,
  speaking_enabled: false,
  dropped_audio_ms: 0,
  source: "meet-tab",
  include_mic: false,
}

const listeningSnapshot = writeWireMessage(MeetingSnapshotSchema, rawListeningSnapshot)

const notes = writeWireMessage(MeetingIntelligenceSchema, {
  meeting_id: "meet_v3",
  summary: "Mac build passed testing. Beta starts Monday.",
  segments: [
    { id: "seg-1", text: "Smoke test passed.", source: "remote", start_ms: 407_000, end_ms: 412_000 },
  ],
  findings: [
    { id: "f-dec", text: "Wait for crash report.", status: "confirmed", segment_ids: ["seg-1"] },
    { id: "f-q", text: "Should beta start with fifty users?", status: "question", segment_ids: ["seg-1"] },
  ],
  proposals: [
    { id: "p-act", text: "Mina shares crash report.", status: "pending", segment_ids: ["seg-1"] },
  ],
})

describe("Web meetings #23–27, #113–114 v3 parity (compare150)", () => {
  for (const phase of ["ready", "joining", "waiting", "left"]) {
    test(`${phase} does not claim to be listening before audio arrives`, () => {
      const desk = createMeetingWorkspace({ request: async () => ({ status: "ok", value: listeningSnapshot }) }, () => scope)
      const snapshot = writeWireMessage(MeetingSnapshotSchema, { ...rawListeningSnapshot, phase })
      const html = renderToString(() => <MeetingSurface meeting={desk} connected generation={1} initialScreen="live" snapshot={snapshot} />)
      expect(html).not.toContain("Listening")
      expect(html).not.toContain("meeting-meter--moving")
      expect(html).toContain("meeting-led--idle")
      if (phase !== "left") expect(html).toContain("Stop")
    })
  }

  test("provider readiness, chat and gaps alone do not confirm audio; a partial transcript does", () => {
    const desk = createMeetingWorkspace({ request: async () => ({ status: "ok", value: listeningSnapshot }) }, () => scope)
    const silentNotes = writeWireMessage(MeetingIntelligenceSchema, {
      meeting_id: "meet_v3",
      segments: [{ id: "chat-1", text: "hello", source: "chat" }, { id: "gap-2", text: "lost", source: "gap" }],
      findings: [], proposals: [],
    })
    const silent = renderToString(() => <MeetingSurface meeting={desk} connected generation={1} initialScreen="live" snapshot={listeningSnapshot} notes={silentNotes} />)
    expect(silent).toContain("Waiting for audio")
    expect(silent).toContain("meeting-led--idle")
    expect(silent).not.toContain("meeting-meter--moving")
    const partial = writeWireMessage(MeetingSnapshotSchema, { ...rawListeningSnapshot, partial_transcript: "first words" })
    const heard = renderToString(() => <MeetingSurface meeting={desk} connected generation={1} initialScreen="live" snapshot={partial} />)
    expect(heard).toContain("first words")
    expect(heard).toContain("meeting-meter--moving")
    const offline = renderToString(() => <MeetingSurface meeting={desk} connected={false} generation={1} initialScreen="live" snapshot={partial} />)
    expect(offline).toContain("meeting-led--idle")
    expect(offline).not.toContain("meeting-meter--moving")
  })

  test("renders idle non-pulsing LED when no active call exists instead of false red recording dot", () => {
    const desk = createMeetingWorkspace({ request: async () => ({ status: "ok", value: listeningSnapshot }) }, () => scope)
    const idleLive = renderToString(() => (
      <MeetingSurface meeting={desk} connected generation={1} initialScreen="live" />
    ))
    expect(idleLive).toContain("meeting-led--idle")
    expect(idleLive).toContain("No active meeting")

    const activeLive = renderToString(() => (
      <MeetingSurface meeting={desk} connected generation={1} initialScreen="live" snapshot={listeningSnapshot} notes={notes} />
    ))
    expect(activeLive).not.toContain("meeting-led--idle")
    expect(activeLive).toContain("meeting-led")
  })

  test("marks live note kinds with semantic tone classes, recap metadata separators, and v3 #113/#114 styling hooks", () => {
    const desk = createMeetingWorkspace({ request: async () => ({ status: "ok", value: listeningSnapshot }) }, () => scope)
    const live = renderToString(() => (
      <MeetingSurface meeting={desk} connected generation={1} initialScreen="live" snapshot={listeningSnapshot} notes={notes} />
    ))
    expect(live).toContain("meeting-note-card--decision")
    expect(live).toContain("meeting-note-card--question")
    expect(live).toContain("meeting-note-card--action")

    const recap = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="recap"
        snapshot={writeWireMessage(MeetingSnapshotSchema, { ...rawListeningSnapshot, phase: "left" })}
        notes={notes}
      />
    ))
    expect(recap).toContain("meeting-meta-sep")
    expect(recap).toContain("meeting-recap-section")

    const tr = renderToString(() => (
      <MeetingTranslationView segments={notes.segments} language="th" initialMode="both" />
    ))
    expect(tr).toContain("meeting-seg--grid")

    const empty = renderToString(() => (
      <MeetingEmptyState ended elapsedMs={4_000} />
    ))
    expect(empty).toContain("meeting-empty-band__eyebrow")
    expect(empty).toContain("MEETING ENDED · 00:04")
  })

  test("preserves interrupted status, retained notes, and audio sources route in empty/unavailable states", () => {
    const desk = createMeetingWorkspace({ request: async () => ({ status: "ok", value: listeningSnapshot }) }, () => scope)
    const chatOnly = writeWireMessage(MeetingIntelligenceSchema, {
      meeting_id: "meet_v3",
      summary: "Kept partial summary",
      segments: [{ id: "chat-1", text: "Agenda link posted", source: "chat", start_ms: 12_000 }],
      findings: [],
      proposals: [],
    })
    const emptyInterrupted = renderToString(() => (
      <MeetingEmptyState ended interrupted elapsedMs={12_000} notes={chatOnly} onAudioSources={() => {}} onNewMeeting={() => {}} />
    ))
    expect(emptyInterrupted).toContain("Finalization interrupted")
    expect(emptyInterrupted).toContain("Kept partial summary")
    expect(emptyInterrupted).toContain("Agenda link posted")
    expect(emptyInterrupted).toContain("Audio sources")
    expect(emptyInterrupted).toContain("New meeting")

    const unavailable = renderToString(() => (
      <MeetingSurface
        meeting={desk}
        connected
        generation={1}
        initialScreen="empty"
        snapshot={writeWireMessage(MeetingSnapshotSchema, { ...rawListeningSnapshot, phase: "interrupted" })}
      />
    ))
    expect(unavailable).toContain("Audio sources")
    expect(unavailable).toContain("New meeting")
  })

  test("meeting.css guards narrow viewports against dangling dividers and note overflow", async () => {
    const css = await Bun.file(new URL("./meeting.css", import.meta.url)).text()
    expect(css).toContain(".meeting-empty-notes, .meeting-empty-view .meeting-note-card, .meeting-empty-view .meeting-fact { min-inline-size:0; overflow-wrap:anywhere; }")
    expect(css).toContain(".meeting-home .meeting-source-row .meeting-divider { display:none; }")
    expect(css).toContain(".meeting-empty-actions .button { flex:1 1 auto; }")
  })
})
