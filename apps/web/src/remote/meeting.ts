import { batch, createSignal } from "solid-js"
import { decodeLossless, isSessionID, type LosslessString } from "@ycoding-ai/remote"
import {
  MeetingCapabilitiesSchema, MeetingIntelligenceSchema, MeetingSnapshotSchema,
  type MeetingCapabilities, type MeetingIntelligence, type MeetingSnapshot,
} from "../../../shared/src/protocol/generated/v5/ycoding/v5/meeting_pb"
import type { ModelRefView } from "./projection"
import { describeOutcome } from "./outcome"
import type { QueryScope, RemoteLink } from "./queries"
import type { VoiceReadiness } from "./voice-preference"
import { writeWireMessage } from "./wire"

export type MeetingReadiness = {
  readonly ready: boolean
  readonly enabled: boolean
  readonly configured: boolean
  readonly provider?: string
  readonly model?: string
  readonly profile?: string
  readonly voice?: string
  readonly setupIssue?: string
}

const [meetingReadiness, setMeetingReadiness] = createSignal<MeetingReadiness | undefined>()
export { meetingReadiness, setMeetingReadiness }

const nonBlank = (field?: LosslessString) => {
  const value = field && decodeLossless(field).trim()
  return value ? value : undefined
}

export function readMeetingReadiness(capabilities: MeetingCapabilities): MeetingReadiness {
  const setupIssue = nonBlank(capabilities.setupIssue)
  return {
    ready: capabilities.enabled && capabilities.configured && !setupIssue,
    enabled: capabilities.enabled,
    configured: capabilities.configured,
    provider: nonBlank(capabilities.defaultProvider),
    model: nonBlank(capabilities.defaultModel),
    profile: nonBlank(capabilities.defaultProfile),
    voice: nonBlank(capabilities.defaultVoice),
    setupIssue,
  }
}

export const meetingOffIssue = "Meeting capture is off. Set meeting.enable to true and meeting.<provider>.profile to an API-key profile in ycoding.json."
export const meetingCheckingIssue = "Checking this machine's meeting setup. Meeting capture stays off until it answers."
export const meetingUnreadable: MeetingReadiness = { ready: false, enabled: false, configured: false, setupIssue: "This machine's meeting setup could not be read. Reconnect, then try again; meeting capture stays off." }

export function meetingGate(readiness: MeetingReadiness | undefined): string | undefined {
  if (!readiness) return meetingCheckingIssue
  return readiness.ready ? undefined : readiness.setupIssue ?? meetingOffIssue
}

export function readVoiceReadiness(capabilities: MeetingCapabilities): VoiceReadiness {
  const rawProvider = nonBlank(capabilities.voiceProvider)
  const provider = rawProvider === "openai" || rawProvider === "google" ? rawProvider : undefined
  const choice = provider === "openai" ? "openaiRealtime" : provider === "google" ? "geminiLive" : undefined
  const setupIssue = nonBlank(capabilities.voiceSetupIssue)
  const enabled = capabilities.voiceEnabled === true
  const configured = capabilities.voiceConfigured === true
  return {
    ready: enabled && configured && choice !== undefined && !setupIssue,
    enabled,
    configured,
    provider,
    choice,
    profile: nonBlank(capabilities.voiceProfile),
    setupIssue,
  }
}

export const participation = [
  { value: "listen", label: "Listen only" },
  { value: "private", label: "Private" },
  { value: "when-addressed", label: "When addressed" },
  { value: "active", label: "Active" },
] as const

export const textOf = (field?: LosslessString) => field && decodeLossless(field)
export const phaseOf = (snapshot: MeetingSnapshot) => textOf(snapshot.phase) ?? "unknown"
export const inCall = (phase: string) => ["joining", "waiting", "listening", "reconnecting"].includes(phase)
export const canSpeak = (snapshot: MeetingSnapshot) => phaseOf(snapshot) === "listening" && snapshot.speakingEnabled && !snapshot.muted && !snapshot.speaking &&
  ["active", "when-addressed"].includes(textOf(snapshot.mode) ?? "")

export type Join = { meet: string; mode: string; speaking_enabled: boolean }
export const validMeet = (value: string) => /^(?:https:\/\/meet\.google\.com\/)?[a-z]{3}-[a-z]{4}-[a-z]{3}$/.test(value)
const validMode = (mode: string) => participation.some(entry => entry.value === mode)
export function validJoin(join: Join) {
  return validMeet(join.meet) && validMode(join.mode)
}

export type MeetingSetup = { title?: string; live_provider?: string; live_model?: string; live_profile?: string; voice?: string; engineering_model?: ModelRefView }
export const validLabel = (value: string) => !/[@/:=\r\n]|(?:^|\s)(?:sk-|AIza)|\b(?:bearer|basic)[ \t]+\S/i.test(value)
export const labelIssue = "Use only a saved profile name, live model name and voice. Keys and URLs aren't accepted."
type Work = { text: string; include_transcript: boolean }
type Action = { operation: "meeting.prompt"; input: Work } | { operation: "meeting.join"; input: Join } |
  { operation: "meeting.control"; input: { action: "mute" | "unmute" | "interrupt" | "enable-speaking" | "disable-speaking" } | { action: "mode"; mode: string } } |
  { operation: "meeting.speak"; input: { text: string; reviewed: true } } | { operation: "meeting.leave"; input?: undefined }

type Room = {
  scope: QueryScope
  workspaceID: string
  meetingID: string
  sessionID: string
  snapshot: MeetingSnapshot
  notes?: MeetingIntelligence
}

const same = (scope: QueryScope, current?: QueryScope) => current?.deviceID === scope.deviceID && current.generation === scope.generation
const message = (cause: unknown) => cause instanceof Error ? cause.message : "Meeting request failed."
class RequestFailure extends Error {
  readonly definitive: boolean
  constructor(text: string, definitive: boolean) {
    super(text)
    this.definitive = definitive
  }
}
type AgentHold = Pick<Room, "workspaceID" | "meetingID" | "sessionID"> & { deviceID: string; agent: string }
type RoomRead = { scope: QueryScope; revision: number; notes: boolean; abort: AbortController; result: Promise<void> }

export function createMeetingWorkspace(link: Pick<RemoteLink, "request">, connection: () => QueryScope | undefined) {
  const [room, setRoom] = createSignal<Room>()
  const [pending, setPending] = createSignal(false)
  const [error, setError] = createSignal("")
  const [readError, setReadError] = createSignal("")
  const [holds, setHolds] = createSignal<readonly AgentHold[]>([])
  const heldAgent = (scope: QueryScope, workspaceID: string) => holds().find(item => item.deviceID === scope.deviceID && item.workspaceID === workspaceID)
  const uncertain = new Map<string, { id: string; body: string }>()
  const [heldWork, setHeldWork] = createSignal<Work>()
  const discardWork = () => {
    if (pending()) return
    uncertain.delete("meeting.prompt")
    setHeldWork(undefined)
  }
  let reading: RoomRead | undefined
  let revision = 0

  const request = async (scope: QueryScope, workspaceID: string, operation: string, input?: Record<string, unknown>, signal?: AbortSignal) => {
    if (!same(scope, connection())) throw new Error("Reconnect to check the meeting.")
    const result = await link.request(scope, operation, { workspaceID, input, signal })
    if (!same(scope, connection())) throw new Error("Connection changed. Check meeting status before trying again.")
    if (result.status !== "ok") throw new RequestFailure(describeOutcome(result, operation) + (result.status === "unknown" ? " Outcome unknown. Nothing was resent." : ""), result.status === "failed")
    return result.value
  }
  const capabilities = async (scope: QueryScope, workspaceID: string) =>
    writeWireMessage(MeetingCapabilitiesSchema, await request(scope, workspaceID, "meeting.capabilities"))
  const inspect = async (scope: QueryScope, workspaceID: string) => {
    const available = await capabilities(scope, workspaceID)
    const latest = available.enabled ? writeWireMessage(MeetingSnapshotSchema, await request(scope, workspaceID, "meeting.snapshot")) : undefined
    return { capabilities: available, latest }
  }
  const mutate = async (scope: QueryScope, workspaceID: string, operation: string, input: Record<string, unknown>) => {
    const body = JSON.stringify([scope.deviceID, workspaceID, input])
    const previous = uncertain.get(operation)
    const id = previous?.body === body ? previous.id : crypto.randomUUID()
    uncertain.set(operation, { id, body })
    const snapshot = writeWireMessage(MeetingSnapshotSchema, await request(scope, workspaceID, operation, { ...input, request_id: id }))
    if (operation !== "meeting.prompt") uncertain.delete(operation)
    return snapshot
  }
  const identify = (scope: QueryScope, workspaceID: string, snapshot: MeetingSnapshot) => {
    const meetingID = textOf(snapshot.meetingId)
    const sessionID = textOf(snapshot.sessionId)
    if (!same(scope, connection()) || !meetingID || !sessionID || !isSessionID(sessionID)) throw new Error("No confirmed private Session for this meeting.")
    return { scope, workspaceID, meetingID, sessionID, snapshot }
  }
  const cancelRead = () => {
    const previous = reading
    reading = undefined
    previous?.abort.abort()
  }
  const bind = (target: Room) => {
    if (heldAgent(target.scope, target.workspaceID)) throw new Error("Retry the selected agent before opening this meeting.")
    if (room()?.scope.deviceID !== target.scope.deviceID || room()?.meetingID !== target.meetingID || room()?.sessionID !== target.sessionID || room()?.workspaceID !== target.workspaceID) {
      uncertain.clear()
      setHeldWork(undefined)
    }
    revision++
    cancelRead()
    setRoom(target)
    setReadError("")
    return target.sessionID
  }
  const busy = async (run: () => Promise<void>) => {
    if (pending()) return false
    const owner = revision
    cancelRead()
    batch(() => { setPending(true); setError("") })
    return run().then(() => true, cause => {
      if (revision === owner || room()) setError(message(cause))
      return false
    }).finally(() => setPending(false))
  }
  const update = (owner: Room, scope: QueryScope, snapshot: MeetingSnapshot) => {
    if (textOf(snapshot.meetingId) !== owner.meetingID || textOf(snapshot.sessionId) !== owner.sessionID) throw new Error("The meeting no longer matches this Session.")
    const current = room()
    if (!current || current.meetingID !== owner.meetingID || current.sessionID !== owner.sessionID || current.scope.deviceID !== scope.deviceID || !same(scope, connection())) return
    if (snapshot.revision < current.snapshot.revision) {
      if (!same(current.scope, scope)) throw new Error("Meeting status is older than the last confirmed snapshot.")
      return
    }
    setRoom({ ...current, scope, snapshot })
    setReadError("")
  }
  const perform = async (action: Action) => {
    const owner = room()
    if (!owner || !same(owner.scope, connection())) throw new Error("Refresh the meeting before continuing.")
    const phase = phaseOf(owner.snapshot)
    if (readError() && action.operation !== "meeting.leave") throw new Error("Refresh the meeting before continuing.")
    if (action.operation === "meeting.control" && (!inCall(phase) || action.input.action === "mode" && !validMode(action.input.mode))) throw new Error("Check the participant and mode before changing audio.")
    if (action.operation === "meeting.prompt") {
      const held = heldWork()
      if (!action.input.text.trim() || action.input.text.length > 16384) throw new Error("Enter a private request of up to 16,384 characters.")
      if (held && (held.text !== action.input.text || held.include_transcript !== action.input.include_transcript)) throw new Error("Check the private Session and retry or discard the previous request first.")
      setHeldWork({ ...action.input })
    }
    if (action.operation === "meeting.join" && (phase !== "ready" || !validJoin(action.input))) throw new Error("Check the Google Meet link or code and participation mode.")
    if (action.operation === "meeting.speak" && (action.input.text.length > 2000 || !canSpeak(owner.snapshot) || !action.input.reviewed || !action.input.text.trim())) throw new Error("Review the speech and check the participant audio.")
    const input = action.operation === "meeting.prompt" ? { text: action.input.text, include_transcript: action.input.include_transcript } : action.input
    let snapshot: MeetingSnapshot
    try {
      snapshot = await mutate(owner.scope, owner.workspaceID, action.operation, { meeting_id: owner.meetingID, ...input })
    } catch (cause) {
      if (action.operation === "meeting.prompt" && cause instanceof RequestFailure && cause.definitive) {
        uncertain.delete("meeting.prompt")
        setHeldWork(undefined)
      }
      throw cause
    }
    update(owner, owner.scope, snapshot)
    if (action.operation === "meeting.prompt") {
      uncertain.delete(action.operation)
      setHeldWork(undefined)
    }
  }
  const switchAgent = async (target: Room, hold: AgentHold) => {
    if (hold.meetingID !== target.meetingID || hold.sessionID !== target.sessionID) throw new Error("Meeting changed. Check the current Session before continuing.")
    const outcome = await link.request(target.scope, "session.switchAgent", { sessionID: hold.sessionID, input: { agent: hold.agent } })
    if (!same(target.scope, connection()) || !holds().includes(hold)) throw new Error("Agent change unconfirmed. Check the private Session before joining.")
    if (outcome.status !== "ok") throw new Error(describeOutcome(outcome, "Agent change"))
    setHolds(items => items.filter(item => item !== hold))
  }
  const retryAgent = (scope: QueryScope, workspaceID: string, open: (id: string) => void) => busy(async () => {
    const hold = heldAgent(scope, workspaceID)
    if (!hold) throw new Error("No agent change to retry.")
    const value = await request(scope, workspaceID, "meeting.snapshot", { meeting_id: hold.meetingID })
    const target = identify(scope, workspaceID, writeWireMessage(MeetingSnapshotSchema, value))
    await switchAgent(target, hold)
    open(bind(target))
  })
  const start = (scope: QueryScope, workspaceID: string, setup: MeetingSetup, agent: string, join: Join | undefined, open: (id: string) => void) => busy(async () => {
    if (heldAgent(scope, workspaceID)) throw new Error("Retry the selected agent on the existing private Session.")
    if (![setup.live_provider, setup.live_model, setup.live_profile, setup.voice].every(value => value === undefined || validLabel(value))) throw new Error(labelIssue)
    if (join && !validJoin(join)) throw new Error("Check the Google Meet link or code and participation mode.")
    const snapshot = await mutate(scope, workspaceID, "meeting.start", setup)
    const target = identify(scope, workspaceID, snapshot)
    if (agent) {
      const hold = { deviceID: scope.deviceID, workspaceID, meetingID: target.meetingID, sessionID: target.sessionID, agent }
      setHolds(items => [...items, hold])
      await switchAgent(target, hold)
    }
    open(bind(target))
    if (join) await perform({ operation: "meeting.join", input: join })
  })
  const refresh = (notes = false) => {
    const owner = room()
    const scope = connection()
    if (!owner || !scope || scope.deviceID !== owner.scope.deviceID || pending()) return Promise.resolve()
    if (reading?.revision === revision && same(reading.scope, scope)) {
      reading.notes ||= notes
      return reading.result
    }
    cancelRead()
    const abort = new AbortController()
    const read: RoomRead = { scope, revision, notes, abort, result: Promise.resolve() }
    reading = read
    const ownsRead = () => reading === read && read.revision === revision && same(scope, connection())
    const input = { meeting_id: owner.meetingID }
    read.result = request(scope, owner.workspaceID, "meeting.snapshot", input, abort.signal).then(async result => {
      if (!ownsRead()) return
      const snapshot = writeWireMessage(MeetingSnapshotSchema, result)
      update(owner, scope, snapshot)
      const current = room()
      if (!read.notes || !ownsRead() || !current || snapshot.revision < current.snapshot.revision) return
      const value = await request(scope, owner.workspaceID, "meeting.intelligence", input, abort.signal)
      if (!ownsRead()) return
      const intelligence = writeWireMessage(MeetingIntelligenceSchema, value)
      if (textOf(intelligence.meetingId) !== owner.meetingID) throw new Error("The notes belong to another meeting.")
      setRoom(previous => previous && { ...previous, notes: intelligence })
    }).catch(cause => { if (ownsRead()) setReadError(message(cause)) }).finally(() => { if (reading === read) reading = undefined })
    return read.result
  }
  return {
    room, heldWork, discardWork, capabilities, inspect, start, pending, error, readError, refresh, heldAgent, retryAgent,
    resume: (scope: QueryScope, workspaceID: string, snapshot: MeetingSnapshot, open: (id: string) => void) => busy(async () => { open(bind(identify(scope, workspaceID, snapshot))) }),
    act: (action: Action) => busy(() => perform(action)),
    verified: () => !!room() && same(room()!.scope, connection()) && !readError(),
    clear: () => { revision++; cancelRead(); uncertain.clear(); setHeldWork(undefined); setRoom(undefined); setHolds([]); setError(""); setReadError("") },
  }
}

export type MeetingWorkspace = ReturnType<typeof createMeetingWorkspace>
