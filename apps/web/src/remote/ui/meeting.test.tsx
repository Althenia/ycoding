import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { PeerRole, ScopeKind, remotePayloadCodecs } from "@ycoding-ai/remote"
import { transportFixture } from "../../../test/wire-peer"
import { createMeetingWorkspace, canSpeak, phaseOf, readMeetingReadiness, readVoiceReadiness, validJoin } from "../meeting"
import type { RemoteRequestOutcome } from "../transport"
import { MeetingBar, MeetingJoinFields, MeetingNotes } from "./meeting"
import { MeetingScreenHost } from "./meeting-jump"
import { MeetingCapabilitiesSchema, MeetingSnapshotSchema } from "../../../../shared/src/protocol/generated/v5/ycoding/v5/meeting_pb"
import { writeWireMessage } from "../wire"

const scope = { deviceID: "machine", generation: 1 }
const workspaceID = "wsp_browser"
const sessionID = "ses_private"
const join = { meet: "https://meet.google.com/abc-defg-hij", mode: "when-addressed", speaking_enabled: false }
const snapshot = {
  meeting_id: "meeting_a", session_id: sessionID, phase: "ready", mode: "when-addressed", revision: 1,
  muted: false, speaking: false, speaking_enabled: false, dropped_audio_ms: 0,
}
const live = { ...snapshot, phase: "listening", revision: 2, speaking_enabled: true }
const notes = {
  meeting_id: "meeting_a", summary: "Consider caching.", segments: [{ id: "seg1", text: "Measure first.", source: "remote" }],
  findings: [{ id: "finding", text: "Bound the cache.", status: "proposed", segment_ids: ["seg1"] }],
  proposals: [{ id: "action", text: "Measure cost.", status: "pending", segment_ids: ["seg1"] }],
}
const capabilities = { enabled: true, configured: true, providers: ["openai", "google"] }

test("a changed meeting review keeps the prepared room and refuses admission without replaying Start", async () => {
  const calls: string[] = []
  const opened: string[] = []
  const desk = createMeetingWorkspace({ request: async (_, operation) => {
    calls.push(operation)
    return { status: "ok", value: operation === "meeting.start" ? snapshot : live }
  } }, () => scope)
  const reviewed = () => false
  expect(await desk.start(scope, workspaceID, {}, "", join, id => opened.push(id), undefined, reviewed)).toBe(false)
  expect(desk.error()).toContain("room or voice changed")
  expect(calls).toEqual(["meeting.start"])
  expect(opened).toEqual([])
  expect(desk.room()?.sessionID).toBe(sessionID)
  expect(await desk.act({ operation: "meeting.join", input: join })).toBe(true)
  expect(calls).toEqual(["meeting.start", "meeting.join"])
})

test("denied admission leaves private work available but rejects a second join and room controls", async () => {
  const calls: string[] = []
  const desk = createMeetingWorkspace({ request: async (_, operation) => {
    calls.push(operation)
    return { status: "ok", value: { ...live, phase: "denied", reason: "Host declined" } }
  } }, () => scope)
  await desk.resume(scope, workspaceID, writeWireMessage(MeetingSnapshotSchema, snapshot), () => {})
  expect(await desk.act({ operation: "meeting.join", input: join })).toBe(false)
  expect(desk.error()).toBe("Host declined")
  expect(phaseOf(desk.room()!.snapshot)).toBe("denied")
  expect(await desk.act({ operation: "meeting.join", input: join })).toBe(false)
  expect(await desk.act({ operation: "meeting.control", input: { action: "unmute" } })).toBe(false)
  expect(await desk.act({ operation: "meeting.prompt", input: { text: "Private", include_transcript: false } })).toBe(true)
  expect(calls).toEqual(["meeting.join", "meeting.prompt"])
})

test("Live Translate is listen-only even when a stale snapshot or Join draft says speech is enabled", async () => {
  const translation = { live_provider: "google", live_model: "gemini-4-live-translate" }
  const calls: string[] = []
  const desk = createMeetingWorkspace({ request: async (_, operation) => {
    calls.push(operation)
    return { status: "ok", value: { ...live, ...translation } }
  } }, () => scope)
  const ready = writeWireMessage(MeetingSnapshotSchema, { ...snapshot, ...translation })
  const listening = writeWireMessage(MeetingSnapshotSchema, { ...live, ...translation })
  expect(canSpeak(listening)).toBe(false)
  await desk.resume(scope, workspaceID, ready, () => {})
  expect(await desk.act({ operation: "meeting.join", input: { ...join, speaking_enabled: true } })).toBe(false)
  await desk.resume(scope, workspaceID, listening, () => {})
  expect(await desk.act({ operation: "meeting.control", input: { action: "enable-speaking" } })).toBe(false)
  expect(await desk.act({ operation: "meeting.speak", input: { text: "Private", reviewed: true } })).toBe(false)
  expect(calls).toEqual([])
})

test("an incompatible Live Translate route refuses public participation before admission, not private Copilot or tab capture", async () => {
  const translation = { live_provider: "google", live_model: "gemini-4-live-translate", live_profile: "private-profile" }
  const sent: string[] = []
  const desk = createMeetingWorkspace({ request: async (_, operation, request) => {
    sent.push(operation)
    if (operation === "meeting.join") {
      expect(request?.input).toMatchObject({ mode: "private", speaking_enabled: false })
      return { status: "ok", value: { ...live, ...translation, mode: "private", speaking_enabled: false } }
    }
    if (operation === "meeting.start") return { status: "ok", value: { ...snapshot, ...translation } }
    throw new Error(operation)
  } }, () => scope)
  for (const mode of ["when-addressed", "active"]) {
    expect(await desk.start(scope, workspaceID, translation, "", { ...join, mode }, () => {})).toBe(false)
    expect(desk.error()).toContain("Copilot")
  }
  expect(sent).toEqual([])
  expect(await desk.start(scope, workspaceID, translation, "", { ...join, mode: "private" }, () => {})).toBe(true)
  for (const mode of ["when-addressed", "active"]) expect(await desk.act({ operation: "meeting.control", input: { action: "mode", mode } })).toBe(false)
  expect(sent).toEqual(["meeting.start", "meeting.join"])
  const fields = renderToString(() => <MeetingJoinFields translate value={join} change={() => {}} />)
  expect(fields).toContain("Copilot")
  expect(fields).not.toContain("Enable speech")
})

test("Live Translate requires explicit private mode and speech off even on an existing ready room or a changed profile", async () => {
  const sent: string[] = []
  const translation = { live_provider: "google", live_model: "gemini-4-live-translate" }
  const desk = createMeetingWorkspace({ request: async (_, operation) => {
    sent.push(operation)
    return { status: "ok", value: { ...snapshot, ...translation } }
  } }, () => scope)
  for (const input of [{ ...join, mode: "listen" }, { ...join, mode: "private", speaking_enabled: true }]) {
    expect(await desk.start(scope, workspaceID, translation, "", input, () => {})).toBe(false)
  }
  expect(sent).toEqual([])
  expect(await desk.start(scope, workspaceID, { live_model: "gemini-4-live" }, "", join, () => {})).toBe(false)
  for (const mode of ["listen", "when-addressed", "active"]) {
    expect(await desk.act({ operation: "meeting.join", input: { ...join, mode } })).toBe(false)
    expect(desk.error()).toContain("Copilot")
  }
  expect(sent).toEqual(["meeting.start"])
})

test("New Meeting offers only optional speech and accepts a valid Meet link or code in every participation mode", () => {
  const html = renderToString(() => <MeetingJoinFields value={join} change={() => {}} />)
  expect(html.match(/role="switch"/g)).toHaveLength(1)
  expect(html).toContain("Enable speech")
  expect(html).not.toContain("checked")
  expect(html).toContain("When addressed")
  for (const value of [{ meet: "" }, { meet: "https://meet.google.com.attendee.test/abc-defg-hij" }, { meet: `${join.meet}?token=1` }, { mode: "automatic" }]) expect(validJoin({ ...join, ...value })).toBe(false)
  expect(validJoin(join)).toBe(true)
  for (const mode of ["listen", "private", "when-addressed", "active"]) {
    expect(validJoin({ ...join, mode, meet: "abc-defg-hij" })).toBe(true)
    expect(canSpeak(writeWireMessage(MeetingSnapshotSchema, { ...live, mode }))).toBe(["when-addressed", "active"].includes(mode))
  }
  for (const change of [{ muted: true }, { speaking: true }, { speaking_enabled: false }, { phase: "waiting" }, { reason: "Paused" }, { reason: "Audio source disconnected" }]) {
    expect(canSpeak(writeWireMessage(MeetingSnapshotSchema, { ...live, ...change }))).toBe(false)
  }
})

test("New Meeting keeps a private start separate and one explicit Join requests admission with speech off", async () => {
  const calls: string[] = []
  const desk = createMeetingWorkspace({ request: async (_, operation, request) => {
    calls.push(operation)
    if (operation === "meeting.start") return { status: "ok", value: snapshot }
    expect(operation).toBe("meeting.join")
    expect(request?.input).toEqual({ ...join, meeting_id: snapshot.meeting_id, request_id: expect.any(String) })
    return { status: "ok", value: { ...snapshot, phase: "waiting", revision: 2 } }
  } }, () => scope)
  expect(await desk.start(scope, workspaceID, {}, "", undefined, () => {})).toBe(true)
  expect(await desk.act({ operation: "meeting.join", input: { ...join, meet: "" } })).toBe(false)
  expect(calls).toEqual(["meeting.start"])
  expect(await desk.act({ operation: "meeting.join", input: join })).toBe(true)
  expect(calls).toEqual(["meeting.start", "meeting.join"])
  expect(phaseOf(desk.room()!.snapshot)).toBe("waiting")
})

test("a blank Start offers the chosen audio on the host once, refresh and a double click never start another room", async () => {
  const calls: string[] = []
  const opened: string[] = []
  const desk = createMeetingWorkspace({ request: async (_, operation, request) => {
    calls.push(operation)
    if (operation === "meeting.start") expect(request?.input).toEqual({ request_id: expect.any(String), capture_source: "system-audio", include_mic: true })
    if (operation === "meeting.snapshot") expect(request?.input).toEqual({ meeting_id: snapshot.meeting_id, include_transcript_channels: true })
    expect(request?.workspaceID).toBe(workspaceID)
    return { status: "ok", value: { ...snapshot, capture_state: "pending", source: "system-audio", include_mic: true } }
  } }, () => scope)
  const start = () => desk.start(scope, workspaceID, {}, "", undefined, id => opened.push(id), { source: "system-audio", includeMic: true })
  const first = start()
  expect(await start()).toBe(false)
  expect(await first).toBe(true)
  await desk.refresh()
  const ready = renderToString(() => <MeetingScreenHost meeting={desk} connected generation={1} deviceID={scope.deviceID} workspaceID={workspaceID} initialScreen="home" readiness={{ ready: true, configured: true, enabled: true }} />)
  expect(ready).toContain("Meeting ready")
  expect(ready).toContain("System audio")
  expect(ready).toContain("Mic on")
  expect(ready).toContain("Not recording")
  expect(ready).toContain("connected computer")
  expect(ready).not.toContain("private chat")
  expect(ready).not.toContain("Start recording")
  expect(await start()).toBe(false)
  expect(opened).toEqual([sessionID])
  expect(calls).toEqual(["meeting.start", "meeting.snapshot"])
})

test("a host offer, source switch, retry and stop use one workspace and Session with no media or host URL", async () => {
  const inputs: unknown[] = []
  const capture = { ...snapshot, mode: "listen", include_mic: false, source: "meet-tab" }
  const f = transportFixture({ handler(request, dispatch, peer) {
    expect(request.workspaceID).toBe(workspaceID)
    expect(request.sessionID).toBeUndefined()
    inputs.push(request.input)
    if (inputs.length === 1 && request.operation === "meeting.start") return peer.result(dispatch, { ...capture, capture_state: "pending" })
    if (inputs.length === 2 && request.operation === "meeting.control") return peer.result(dispatch, { ...capture, source: "system-audio", include_mic: true, capture_state: "pending", revision: 2 })
    if (inputs.length === 3 && request.operation === "meeting.snapshot") return peer.result(dispatch, { ...capture, source: "system-audio", include_mic: true, phase: "reconnecting", capture_state: "lost", revision: 3 })
    if (inputs.length === 4 && request.operation === "meeting.control") return peer.result(dispatch, { ...capture, source: "system-audio", include_mic: true, capture_state: "pending", revision: 4 })
    if (inputs.length === 5 && request.operation === "meeting.leave") return peer.result(dispatch, { ...snapshot, phase: "left", revision: 5 })
    throw new Error(`Unexpected operation ${request.operation}`)
  } })
  const desk = createMeetingWorkspace({ request: (_, operation, request) => f.transport.request(operation, request) }, () => scope)
  const change = () => desk.act({ operation: "meeting.control", input: { action: "capture", capture_source: "system-audio", include_mic: true } })
  try {
    expect(await desk.start(scope, workspaceID, {}, "", undefined, () => {}, { source: "meet-tab", includeMic: false })).toBe(true)
    expect(await desk.act({ operation: "meeting.control", input: { action: "capture", capture_source: "meet-tab", include_mic: false } })).toBe(false)
    const switching = change()
    expect(await change()).toBe(false)
    expect(await switching).toBe(true)
    await desk.refresh()
    expect(await desk.act({ operation: "meeting.control", input: { action: "retry" } })).toBe(true)
    expect(await desk.act({ operation: "meeting.leave" })).toBe(true)
    expect(await change()).toBe(false)
    expect(desk.room()?.sessionID).toBe(sessionID)
    const request = { request_id: expect.any(String), meeting_id: snapshot.meeting_id }
    expect(inputs).toEqual([
      { request_id: expect.any(String), capture_source: "meet-tab", include_mic: false },
      { ...request, action: "capture", capture_source: "system-audio", include_mic: true },
      { meeting_id: snapshot.meeting_id, include_transcript_channels: true },
      { ...request, action: "retry" },
      request,
    ])
  } finally { f.transport.close() }
})

test("a peer without host offers receives neither a blank Start nor a capture control; a normal join still works", async () => {
  const calls: string[] = []
  const desk = createMeetingWorkspace({ hasMatchingContract: () => false, request: async (_, operation, request) => {
    calls.push(operation)
    if (operation === "meeting.start") {
      expect(request?.input).toEqual({ request_id: expect.any(String) })
      return { status: "ok", value: snapshot }
    }
    if (operation !== "meeting.join") throw new Error(`Unexpected operation ${operation}`)
    return { status: "ok", value: { ...snapshot, phase: "waiting", revision: 2 } }
  } }, () => scope)
  const selection = { source: "meet-tab", includeMic: false } as const
  expect(await desk.start(scope, workspaceID, {}, "", undefined, () => {}, selection)).toBe(false)
  expect(desk.error()).toContain("does not support")
  expect(calls).toEqual([])
  expect(await desk.start(scope, workspaceID, {}, "", join, () => {}, selection)).toBe(true)
  expect(await desk.act({ operation: "meeting.control", input: { action: "capture", capture_source: "system-audio", include_mic: false } })).toBe(false)
  expect(calls).toEqual(["meeting.start", "meeting.join"])
})

test("a host offer with no capture status retains the ready Session without presenting an unverified recording", async () => {
  const calls: string[] = []
  const desk = createMeetingWorkspace({ request: async (_, operation) => {
    calls.push(operation)
    return { status: "ok", value: snapshot }
  } }, () => scope)
  const selection = { source: "meet-tab", includeMic: false } as const
  expect(await desk.start(scope, workspaceID, {}, "", undefined, () => {}, selection)).toBe(false)
  expect(desk.room()?.meetingID).toBe(snapshot.meeting_id)
  expect(desk.error()).toContain("not confirm")
  expect(desk.room()?.clock?.since).toBeUndefined()
  expect(await desk.start(scope, workspaceID, {}, "", undefined, () => {}, selection)).toBe(false)
  expect(calls).toEqual(["meeting.start"])
})

test("the binary Remote peer receives a workspace-bound meeting and switches the private Session agent before joining", async () => {
  const setup = { live_provider: "google", live_model: "example", live_profile: "team", voice: "voice", engineering_model: { providerID: "openai", id: "example-engineering" } }
  const calls: string[] = []
  const f = transportFixture({ handler(request, dispatch, peer) {
    const op = request.operation
    calls.push(op)
    if (op === "session.switchAgent") {
      expect(request).toMatchObject({ sessionID, input: { agent: "architect" } })
      peer.result(dispatch, { data: {} })
      return
    }
    expect(request.workspaceID).toBe(workspaceID)
    expect(dispatch.operation.roleScopes.find(rule => rule.role === PeerRole.REMOTE_CLIENT)?.scopes).toEqual([ScopeKind.WORKSPACE])
    if (op === "meeting.capabilities") {
      expect(request.input).toEqual({ include_voice_routes: true })
      return peer.result(dispatch, { ...capabilities, voice_routes: { choices: [] } })
    }
    if (op === "meeting.snapshot") return peer.result(dispatch, { ...snapshot, meeting_id: undefined, session_id: undefined, phase: "idle" })
    if (op === "meeting.start") {
      expect(request.input).toEqual({ ...setup, request_id: expect.any(String) })
      return peer.result(dispatch, snapshot)
    }
    if (op === "meeting.join") {
      expect(request.input).toEqual({ ...join, meeting_id: snapshot.meeting_id, request_id: expect.any(String) })
      return peer.result(dispatch, { ...live, speaking_enabled: false, phase: "waiting" })
    }
    throw new Error(`Unexpected operation ${op}`)
  } })
  const desk = createMeetingWorkspace({ request: (_, operation, request) => f.transport.request(operation, request) }, () => scope)
  try {
    expect(remotePayloadCodecs.has("agent.list")).toBe(false)
    const inspection = await desk.inspect(scope, workspaceID)
    expect(inspection.latest?.meetingId).toBeUndefined()
    expect(inspection.capabilities.configured).toBe(true)
    expect(readVoiceReadiness(inspection.capabilities).voiceRoutes?.choices).toEqual([])
    const opened: string[] = []
    expect(await desk.start(scope, workspaceID, setup, "architect", join, id => opened.push(id))).toBe(true)
    expect(calls).toEqual(["meeting.capabilities", "meeting.snapshot", "meeting.start", "session.switchAgent", "meeting.join"])
    expect(opened).toEqual([sessionID])
    expect(phaseOf(desk.room()!.snapshot)).toBe("waiting")
    expect(canSpeak(desk.room()!.snapshot)).toBe(false)
    const bar = renderToString(() => <MeetingBar meeting={desk} connected generation={1} />)
    for (const label of ["waiting", "Private chat", "Mute", "Interrupt speech", "Leave"]) expect(bar).toContain(label)
    const issue = "Meeting capture is off. Set meeting.enable to true and meeting.google.profile to an API-key profile in ycoding.json."
    const gated = renderToString(() => <MeetingBar meeting={desk} connected generation={1} readiness={{ ready: false, enabled: false, configured: false, setupIssue: issue }} />)
    expect(gated).toContain('aria-disabled="true"')
    expect(gated).toContain(`data-tooltip="${issue}"`)
    expect(gated).toMatch(/aria-label="Leave"|Leave<\/button>/)
    expect(bar).toContain('aria-disabled="true"')
    expect(bar).toContain("Checking this machine's meeting setup")
  } finally { f.transport.close() }
})

test("voice discovery distinguishes legacy, empty and current offers without exposing stale profiles", () => {
  const base = { ...capabilities, voice_enabled: true, voice_configured: true, voice_provider: "google", voice_profile: "legacy" }
  const choice = { provider: "google", model: "live", label: "Studio", selected: true, token: "a".repeat(64) }
  const revision = "f".repeat(64)
  const decode = (choices: readonly typeof choice[]) => readVoiceReadiness(writeWireMessage(MeetingCapabilitiesSchema, {
    ...base, voice_routes: { choices, revision },
  }))
  expect(readVoiceReadiness(writeWireMessage(MeetingCapabilitiesSchema, base)).voiceRoutes).toBeUndefined()
  expect(decode([])).toMatchObject({ ready: false, voiceRoutes: { choices: [], revision } })
  const current = decode([choice, { ...choice, provider: "unknown" }, { ...choice, token: "0".repeat(63) + "z" }])
  expect(current.profile).toBeUndefined()
  expect(current).toMatchObject({ ready: true, choice: "geminiLive", voiceRoutes: { choices: [choice], revision } })
  const replaced = decode([{ ...choice, token: "b".repeat(64) }])
  expect(replaced.voiceRoutes?.choices.map(route => route.token)).toEqual(["b".repeat(64)])
})

test("readMeetingReadiness and readVoiceReadiness decode server capabilities without fallback", () => {
  const voiceIssue = "voice.openai.profile is not set. Add an OpenAI API-key profile in Integrations, then set voice.openai.profile in ycoding.json."
  const meetingIssue = "Meeting capture is off. Set meeting.enable to true and meeting.google.profile to an API-key profile in ycoding.json."
  const caps = writeWireMessage(MeetingCapabilitiesSchema, {
    enabled: false,
    configured: false,
    providers: ["openai", "google"],
    default_provider: "google",
    default_model: "gemini-4-live-translate",
    default_voice: "Charon",
    setup_issue: meetingIssue,
    voice_enabled: true,
    voice_configured: false,
    voice_provider: "openai",
    voice_setup_issue: voiceIssue,
  })
  expect(readMeetingReadiness(caps)).toMatchObject({ ready: false, enabled: false, configured: false, provider: "google", setupIssue: meetingIssue })
  expect(readVoiceReadiness(caps)).toMatchObject({ ready: false, enabled: true, configured: false, provider: "openai", choice: "openaiRealtime", setupIssue: voiceIssue })
  const readyCaps = writeWireMessage(MeetingCapabilitiesSchema, {
    enabled: true,
    configured: true,
    providers: ["openai", "google"],
    default_provider: "google",
    default_profile: "work-google",
    voice_enabled: true,
    voice_configured: true,
    voice_provider: "google",
    voice_profile: "work-google",
  })
  expect(readMeetingReadiness(readyCaps)).toMatchObject({ ready: true, profile: "work-google", setupIssue: undefined })
  expect(readVoiceReadiness(readyCaps)).toMatchObject({ ready: true, provider: "google", choice: "geminiLive", profile: "work-google", setupIssue: undefined })
})

test("unknown speech is never replayed on reconnect; refresh is read-only and stale replies cannot replace the active Session", async () => {
  const calls: string[] = []
  const ids: unknown[] = []
  let owner = scope
  const response = Promise.withResolvers<RemoteRequestOutcome>()
  const desk = createMeetingWorkspace({ request: async (_, operation, request) => {
    calls.push(operation)
    expect(request?.workspaceID).toBe(workspaceID)
    if (operation === "meeting.start") return { status: "ok", value: live }
    expect(request?.input?.meeting_id).toBe(snapshot.meeting_id)
    if (operation === "meeting.snapshot") return { status: "ok", value: live }
    if (operation === "meeting.intelligence") return { status: "ok", value: notes }
    if (operation === "meeting.leave") return { status: "ok", value: { ...live, revision: 3, phase: "left" } }
    if (operation !== "meeting.speak") throw new Error(operation)
    expect(request?.input).toMatchObject({ text: "Reviewed", reviewed: true })
    ids.push(request?.input?.request_id)
    return response.promise
  } }, () => owner)
  await desk.start(owner, workspaceID, {}, "", undefined, () => {})
  const speak = () => desk.act({ operation: "meeting.speak", input: { text: "Reviewed", reviewed: true } })
  const attempt = speak()
  expect(await speak()).toBe(false)
  response.resolve({ status: "unknown", error: { code: "outcome_unknown", message: "Connection lost" } })
  expect(await attempt).toBe(false)
  expect(desk.error()).toContain("Outcome unknown")
  owner = { ...scope, generation: 2 }
  expect(desk.verified()).toBe(false)
  await desk.refresh(true)
  expect(calls).toEqual(["meeting.start", "meeting.speak", "meeting.snapshot", "meeting.intelligence"])
  expect(desk.verified()).toBe(true)
  const html = renderToString(() => <MeetingNotes notes={desk.room()?.notes} />)
  for (const text of ["Measure first.", "Consider caching.", "Bound the cache.", "Measure cost.", "proposed"]) expect(html).toContain(text)
  expect(html).not.toContain("remote")
  expect(html).not.toContain("<button")
  await speak()
  expect(ids).toEqual([expect.any(String), ids[0]])
  expect(await desk.act({ operation: "meeting.leave" })).toBe(true)
  await desk.refresh()
  expect(phaseOf(desk.room()!.snapshot)).toBe("left")
  expect(desk.room()?.sessionID).toBe(sessionID)
  const bar = renderToString(() => <MeetingBar meeting={desk} connected generation={owner.generation} />)
  expect(bar).toContain("Private chat")
  expect(bar).not.toContain("Interrupt speech")
  expect(await speak()).toBe(false)
  expect(ids).toHaveLength(2)
})

test("a reconnect verifies the room without waiting for an obsolete read or adopting its failure", async () => {
  const obsolete = Promise.withResolvers<RemoteRequestOutcome>()
  const current = Promise.withResolvers<RemoteRequestOutcome>()
  const calls: string[] = []
  let owner = scope
  const desk = createMeetingWorkspace({ request: async (issued, operation, request) => {
    calls.push(`${issued.generation}:${operation}`)
    expect(request?.workspaceID).toBe(workspaceID)
    if (operation === "meeting.start") return { status: "ok", value: live }
    expect(request?.input).toEqual({ meeting_id: snapshot.meeting_id, include_transcript_channels: true })
    if (operation === "meeting.intelligence") return { status: "ok", value: notes }
    if (operation === "meeting.snapshot") return issued.generation === scope.generation ? obsolete.promise : current.promise
    throw new Error(`Unexpected operation ${operation}`)
  } }, () => owner)
  await desk.start(owner, workspaceID, {}, "", undefined, () => {})
  const olderRead = desk.refresh()
  owner = { ...scope, generation: 2 }
  const newRead = desk.refresh()
  const withNotes = desk.refresh(true)
  current.resolve({ status: "ok", value: { ...live, revision: 3 } })
  obsolete.resolve({ status: "failed", error: { code: "forbidden", message: "Obsolete scope" } })
  await Promise.all([olderRead, newRead, withNotes])
  expect(calls).toEqual(["1:meeting.start", "1:meeting.snapshot", "2:meeting.snapshot", "2:meeting.intelligence"])
  expect(desk.verified()).toBe(true)
  expect(desk.readError()).toBe("")
  expect(desk.room()).toMatchObject({ scope: owner, snapshot: { revision: 3n }, notes: { segments: [expect.anything()] } })
})

test("a snapshot for a different private Session cannot authorize public speech", async () => {
  const calls: string[] = []
  const desk = createMeetingWorkspace({ request: async (_, operation) => {
    calls.push(operation)
    if (operation === "meeting.start") return { status: "ok", value: live }
    if (operation === "meeting.snapshot") return { status: "ok", value: { ...live, revision: 3, session_id: "ses_changed" } }
    return { status: "ok", value: live }
  } }, () => scope)
  await desk.start(scope, workspaceID, {}, "", undefined, () => {})
  await desk.refresh()
  expect(desk.verified()).toBe(false)
  expect(await desk.act({ operation: "meeting.speak", input: { text: "Reviewed", reviewed: true } })).toBe(false)
  expect(calls).toEqual(["meeting.start", "meeting.snapshot"])
  expect(desk.room()?.sessionID).toBe(sessionID)
})

test("disabled runtime never receives a snapshot probe and a rejected agent switch cannot join", async () => {
  const calls: string[] = []
  const desk = createMeetingWorkspace({ request: async (_, operation) => {
    calls.push(operation)
    if (operation === "meeting.capabilities") return { status: "ok", value: { ...capabilities, enabled: false, configured: false } }
    if (operation === "meeting.start") return { status: "ok", value: snapshot }
    if (operation === "session.switchAgent") return { status: "failed", error: { code: "forbidden", message: "Agent unavailable" } }
    throw new Error(operation)
  } }, () => scope)
  expect((await desk.inspect(scope, workspaceID)).capabilities.enabled).toBe(false)
  expect(calls).toEqual(["meeting.capabilities"])
  expect(await desk.start(scope, workspaceID, {}, "architect", join, () => { throw new Error("Opening a rejected agent is not permitted") })).toBe(false)
  expect(desk.error()).toContain("Agent unavailable")
  expect(calls).toEqual(["meeting.capabilities", "meeting.start", "session.switchAgent"])
})

for (const status of ["failed", "unknown"] as const) test(`${status} agent switch blocks resume until explicit retry on the same private Session`, async () => {
  let current = scope
  const calls: string[] = []
  const opened: string[] = []
  const open = (id: string) => { opened.push(id) }
  const desk = createMeetingWorkspace({ request: async (_, operation, request) => {
    calls.push(operation)
    if (operation === "meeting.start" || operation === "meeting.snapshot") return { status: "ok", value: snapshot }
    if (operation !== "session.switchAgent") throw new Error(operation)
    expect(request).toEqual({ sessionID, input: { agent: "architect" } })
    if (calls.length === 2) return status === "failed" ? { status, error: { code: "forbidden", message: "Refused" } } : { status, error: { code: "outcome_unknown", message: "Unconfirmed" } }
    return { status: "ok", value: { data: {} } }
  } }, () => current)
  expect(await desk.start(current, workspaceID, {}, "architect", join, open)).toBe(false)
  current = { ...scope, generation: 2 }
  expect(desk.heldAgent(current, workspaceID)?.agent).toBe("architect")
  expect(await desk.resume(current, workspaceID, writeWireMessage(MeetingSnapshotSchema, snapshot), open)).toBe(false)
  expect(await desk.start(current, workspaceID, {}, "", undefined, open)).toBe(false)
  expect(desk.room()).toBeUndefined()
  expect(opened).toEqual([])
  expect(calls).toEqual(["meeting.start", "session.switchAgent"])
  expect(await desk.retryAgent(current, workspaceID, open)).toBe(true)
  expect(calls).toEqual(["meeting.start", "session.switchAgent", "meeting.snapshot", "session.switchAgent"])
  expect(opened).toEqual([sessionID])
  expect(desk.room()?.sessionID).toBe(sessionID)
  expect(desk.heldAgent(current, workspaceID)).toBeUndefined()
})

test("agent retry rejects a changed private Session before dispatching the switch", async () => {
  const calls: string[] = []
  const desk = createMeetingWorkspace({ request: async (_, operation) => {
    calls.push(operation)
    if (operation === "meeting.start") return { status: "ok", value: snapshot }
    if (operation === "meeting.snapshot") return { status: "ok", value: { ...snapshot, session_id: "ses_changed" } }
    return { status: "failed", error: { code: "forbidden", message: "Refused" } }
  } }, () => scope)
  const open = () => { throw new Error("Changed Session cannot open") }
  expect(await desk.start(scope, workspaceID, {}, "architect", undefined, open)).toBe(false)
  expect(await desk.retryAgent(scope, workspaceID, open)).toBe(false)
  expect(desk.error()).toContain("Meeting changed")
  expect(desk.room()).toBeUndefined()
  expect(calls).toEqual(["meeting.start", "session.switchAgent", "meeting.snapshot"])
})

test("meeting setup refuses URL and key-like labels before dispatch", async () => {
  const calls: string[] = []
  const desk = createMeetingWorkspace({ request: async (_, operation) => {
    calls.push(operation)
    return { status: "ok", value: snapshot }
  } }, () => scope)
  for (const field of ["live_profile", "live_model", "voice"]) {
    for (const value of ["sk-not-a-label", "AIza-invalid", "https://example.invalid", "name@example.invalid", "secret=example", "Bearer synthetic", "Basic synthetic", "a\nb"]) {
      expect(await desk.start(scope, workspaceID, { [field]: value }, "", undefined, () => {})).toBe(false)
      expect(desk.error()).not.toContain(value)
    }
  }
  expect(calls).toEqual([])
  expect(await desk.start(scope, workspaceID, { live_profile: "Team Blue", live_model: "live-example", voice: "River" }, "", undefined, () => {})).toBe(true)
  expect(calls).toEqual(["meeting.start"])
})

test("lost private work admission survives mute and reconnect; only an explicit retry reuses its v5 ID", async () => {
  const calls: string[] = []
  const ids: unknown[] = []
  let current = scope
  let state = live
  const f = transportFixture({ handler(request, dispatch, peer) {
    const op = request.operation
    calls.push(op)
    expect(request.workspaceID).toBe(workspaceID)
    expect(request.input?.meeting_id).toBe(snapshot.meeting_id)
    if (op === "meeting.prompt") {
      expect(request.input).toEqual({ meeting_id: snapshot.meeting_id, request_id: expect.any(String), text: "Check the build", include_transcript: true })
      ids.push(request.input?.request_id)
      if (ids.length === 1) return
    } else if (op === "meeting.control") {
      expect(request.input?.action).toBe("mute")
      state = { ...live, muted: true, revision: 3 }
    } else if (op !== "meeting.snapshot") throw new Error(op)
    peer.result(dispatch, state)
  } })
  const desk = createMeetingWorkspace({ request: (_, operation, request) => f.transport.request(operation, request) }, () => current)
  try {
    await desk.resume(current, workspaceID, writeWireMessage(MeetingSnapshotSchema, live), () => {})
    const send = () => desk.act({ operation: "meeting.prompt", input: { text: "Check the build", include_transcript: true } })
    const pending = send()
    f.sockets[0]!.drop()
    expect(await pending).toBe(false)
    expect(desk.error()).toContain("Outcome unknown")
    f.advance(2)
    f.sockets[1]!.open()
    expect(f.sockets[1]!.requests()).toEqual([])
    current = { ...scope, generation: 2 }
    await desk.refresh()
    expect(await desk.act({ operation: "meeting.control", input: { action: "mute" } })).toBe(true)
    expect(await desk.act({ operation: "meeting.speak", input: { reviewed: true, text: "Not allowed" } })).toBe(false)
    expect(calls).toEqual(["meeting.prompt", "meeting.snapshot", "meeting.control"])
    expect(await send()).toBe(true)
    expect(ids).toEqual([expect.any(String), ids[0]])
    expect(await send()).toBe(true)
    expect(ids[2]).not.toBe(ids[0])
  } finally { f.transport.close() }
})

test("denied admission leaves private work available but rejects a second join and room controls", async () => {
  const calls: string[] = []
  const desk = createMeetingWorkspace({ request: async (_, operation) => {
    calls.push(operation)
    return { status: "ok", value: { ...live, phase: "denied", reason: "Host declined" } }
  } }, () => scope)
  await desk.resume(scope, workspaceID, writeWireMessage(MeetingSnapshotSchema, snapshot), () => {})
  await desk.act({ operation: "meeting.join", input: join })
  expect(phaseOf(desk.room()!.snapshot)).toBe("denied")
  expect(await desk.act({ operation: "meeting.join", input: join })).toBe(false)
  expect(await desk.act({ operation: "meeting.control", input: { action: "unmute" } })).toBe(false)
  expect(await desk.act({ operation: "meeting.prompt", input: { text: "Private", include_transcript: false } })).toBe(true)
  expect(calls).toEqual(["meeting.join", "meeting.prompt"])
})

test("intelligence shows evidence references, timing, plan and unavailable source IDs as inert text", () => {
  const desk = createMeetingWorkspace({ request: async (_, operation) => ({ status: "ok", value: operation === "meeting.snapshot" ? live : { ...notes, plan: "<button>Check</button>", segments: [{ ...notes.segments[0], start_ms: 0, end_ms: 1200 }], proposals: [{ ...notes.proposals[0], segment_ids: ["missing"] }] } }) }, () => scope)
  return desk.resume(scope, workspaceID, writeWireMessage(MeetingSnapshotSchema, live), () => {}).then(() => desk.refresh(true)).then(() => {
    const html = renderToString(() => <MeetingNotes notes={desk.room()?.notes} />)
    for (const detail of ["0–1200 ms", "Evidence: seg1", "missing (unavailable)", "&lt;button"]) expect(html).toContain(detail)
    expect(html).not.toContain("<button")
  })
})

test("an unconfirmed private request cannot follow matching workspace, meeting and Session IDs onto a different device", async () => {
  let owner = scope
  const ids: unknown[] = []
  const desk = createMeetingWorkspace({ request: async (current, operation, request) => {
    expect(operation).toBe("meeting.prompt")
    ids.push(request?.input?.request_id)
    if (current.deviceID === scope.deviceID) return { status: "unknown", error: { code: "outcome_unknown", message: "Lost admission" } }
    return { status: "ok", value: live }
  } }, () => owner)
  const resume = () => desk.resume(owner, workspaceID, writeWireMessage(MeetingSnapshotSchema, live), () => {})
  const send = () => desk.act({ operation: "meeting.prompt", input: { text: "Private", include_transcript: false } })
  await resume()
  expect(await send()).toBe(false)
  expect(desk.heldWork()?.text).toBe("Private")
  owner = { deviceID: "different", generation: 1 }
  await resume()
  expect(desk.heldWork()).toBeUndefined()
  expect(await send()).toBe(true)
  expect(ids).toHaveLength(2)
  expect(ids[0]).not.toBe(ids[1])
})

test("definitive refusal on private work releases heldWork and issues a fresh request_id next time", async () => {
  const ids: unknown[] = []
  const desk = createMeetingWorkspace({ request: async (_, operation, request) => {
    expect(operation).toBe("meeting.prompt")
    ids.push(request?.input?.request_id)
    if (ids.length === 1) return { status: "failed", error: { code: "invalid_message", message: "Prompt refused" } }
    return { status: "ok", value: live }
  } }, () => scope)
  await desk.resume(scope, workspaceID, writeWireMessage(MeetingSnapshotSchema, live), () => {})
  expect(await desk.act({ operation: "meeting.prompt", input: { text: "Private", include_transcript: false } })).toBe(false)
  expect(desk.heldWork()).toBeUndefined()
  expect(desk.error()).toContain("Prompt refused")
  expect(await desk.act({ operation: "meeting.prompt", input: { text: "Private edited", include_transcript: false } })).toBe(true)
  expect(ids).toHaveLength(2)
  expect(ids[0]).not.toBe(ids[1])
})
