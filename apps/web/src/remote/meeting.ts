import { batch, createSignal, createEffect, createMemo, on, onCleanup } from "solid-js"
import { decodeLossless, encodeLossless, isSessionID, type LosslessString } from "@ycoding-ai/remote"
import { browserStorage, readStored, writeStored } from "../lib/storage"
import {
  MeetingCapabilitiesSchema, MeetingIntelligenceSchema, MeetingSnapshotSchema,
  type MeetingCapabilities, type MeetingIntelligence, type MeetingSnapshot,
} from "../../../shared/src/protocol/generated/v5/ycoding/v5/meeting_pb"
import type { ModelRefView } from "./projection"
import { describeOutcome } from "./outcome"
import type { QueryScope, RemoteLink } from "./queries"
import type { VoiceAccount, VoiceReadiness } from "./voice-preference"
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
  const offered = capabilities.voiceRoutes
  const voiceRoutes = offered && {
    revision: offered.revision,
    choices: offered.choices.flatMap((route): VoiceAccount[] => {
      if (route.provider !== "openai" && route.provider !== "google" || !/^[a-f0-9]{64}$/.test(route.token)) return []
      if (!route.label.trim() || !route.model.trim() || /[a-f0-9]{64}/.test(route.label) || /[a-f0-9]{64}/.test(route.model)) return []
      return [{ provider: route.provider, model: route.model, label: route.label, token: route.token, selected: route.selected }]
    }),
  }
  const setupIssue = nonBlank(capabilities.voiceSetupIssue)
  const enabled = capabilities.voiceEnabled
  const configured = capabilities.voiceConfigured
  return {
    ready: enabled && configured && choice !== undefined && !setupIssue && (!voiceRoutes || voiceRoutes.choices.length > 0),
    enabled,
    configured,
    provider,
    choice,
    ...(voiceRoutes ? { voiceRoutes } : { profile: nonBlank(capabilities.voiceProfile) }),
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
export const captureStateOf = (snapshot?: MeetingSnapshot) => textOf(snapshot?.captureState)
export const isAgentCapture = (snapshot: MeetingSnapshot) => !!textOf(snapshot.meetingId) && textOf(snapshot.mode) === "listen" && !textOf(snapshot.liveProvider) && !snapshot.source
export const isCaptureMeeting = (snapshot: MeetingSnapshot) => captureStateOf(snapshot) !== undefined || isAgentCapture(snapshot)
const audioFreshnessMs = 2000
export const captureWatchDelay = (snapshot?: MeetingSnapshot) => ["pending", "silent", "flowing"].includes(captureStateOf(snapshot) ?? "") ? audioFreshnessMs / 2 : 3000
export const canRetryCapture = (state?: string) => state === "denied" || state === "unavailable" || state === "lost"
export const canJoinMeeting = (snapshot: MeetingSnapshot) => phaseOf(snapshot) === "ready" && !isAgentCapture(snapshot) && [undefined, "pending", "denied", "unavailable"].includes(captureStateOf(snapshot))
export function captureNotice(state?: string) {
  switch (state) {
    case "pending": return "Not recording. On the connected computer, open this meeting in YCoding and choose Share on this computer."
    case "denied": return "Not recording. Audio sharing was declined on the connected computer. Retry to request permission again."
    case "unavailable": return "Not recording. Audio sharing is unavailable. Check the source on the connected computer or choose another source."
    case "silent": return "No audio detected. Check that the selected source is playing and audio sharing is on."
    case "paused": return "Paused"
    case "lost": return "Audio source disconnected. Retry to request sharing again on the connected computer."
    case "flowing": return undefined
    case undefined: return undefined
    default: return "Audio capture status is not available."
  }
}
const activeMeeting = (snapshot: MeetingSnapshot) => inCall(phaseOf(snapshot)) || phaseOf(snapshot) === "leaving" || phaseOf(snapshot) === "ready" && isCaptureMeeting(snapshot)
export const inCall = (phase: string) => ["joining", "waiting", "listening", "reconnecting"].includes(phase)
export const canSpeak = (snapshot: MeetingSnapshot) => phaseOf(snapshot) === "listening" && !isCaptureMeeting(snapshot) && snapshot.speakingEnabled && !snapshot.muted && !snapshot.speaking && !isPausedSnapshot(snapshot) && !isDisconnectedSnapshot(snapshot) &&
  ["active", "when-addressed"].includes(textOf(snapshot.mode) ?? "")

export type Join = { meet: string; mode: string; speaking_enabled: boolean; source?: MeetingSource; include_mic?: boolean }
export const validMeet = (value: string) => /^(?:https:\/\/meet\.google\.com\/)?[a-z]{3}-[a-z]{4}-[a-z]{3}$/.test(value)
const validMode = (mode: string) => participation.some(entry => entry.value === mode)
const validSource = (source?: string): source is MeetingSource => source === "meet-tab" || source === "system-audio"
export function validJoin(join: Join) {
  return validMeet(join.meet) && validMode(join.mode) && (join.source === undefined || validSource(join.source))
}

function isLosslessLike(value: object): value is LosslessString {
  return "encoding" in value || "value" in value || "raw" in value
}

export function snapshotCaptureSource(snapshot: MeetingSnapshot): MeetingSource | undefined {
  const raw = textOf(snapshot.source)
  return validSource(raw) ? raw : undefined
}

export function snapshotIncludeMic(snapshot: MeetingSnapshot): boolean | undefined {
  return Object.hasOwn(snapshot, "includeMic") ? snapshot.includeMic : undefined
}

export type MeetingSetup = { title?: string; live_provider?: string; live_model?: string; live_profile?: string; voice?: string; engineering_model?: ModelRefView }
export const validLabel = (value: string) => !/[@/:=\r\n]|(?:^|\s)(?:sk-|AIza)|\b(?:bearer|basic)[ \t]+\S/i.test(value)
export type MeetingControlAction = "mute" | "unmute" | "interrupt" | "enable-speaking" | "disable-speaking" | "pause" | "resume" | "retry"
export type MeetingScreen = "home" | "live" | "paused" | "ask" | "recap" | "sources" | "disconnected" | "settings" | "translation" | "empty"
export type MeetingSource = "meet-tab" | "system-audio"
export type MeetingLanguage = "en" | "th"
export type MeetingTranslationMode = "original" | "translation" | "both"
export type MeetingPreferences = {
  readonly source: MeetingSource
  readonly includeMic: boolean
  readonly language: MeetingLanguage
  readonly followLive: boolean
}
export const DEFAULT_MEETING_PREFERENCES: MeetingPreferences = {
  source: "meet-tab",
  includeMic: false,
  language: "en",
  followLive: true,
}
export type MeetingRecentItem = {
  readonly id: string
  readonly sessionID?: string
  readonly title: string
  readonly status: string
  readonly createdAt: string
  readonly updatedAt: string
  readonly elapsedMs?: number
}

export type ReopenedMeeting = {
  readonly scope: QueryScope
  readonly workspaceID: string
  readonly item: MeetingRecentItem
  readonly notes: MeetingIntelligence
}

function readWireText(value: unknown): string | undefined {
  if (typeof value === "string") return value
  if (value && typeof value === "object") {
    const raw = Reflect.get(value, "value")
    if (typeof raw === "string") return raw
    return isLosslessLike(value) ? textOf(value) : undefined
  }
  return undefined
}

function readWireNumber(value: unknown): number | undefined {
  if (typeof value === "number" && Number.isFinite(value) && value >= 0) return value
  if (typeof value === "bigint" && value >= 0n) return Number(value)
  if (typeof value === "string" && /^\d+$/.test(value)) return Number(value)
  return undefined
}

export function parseMeetingSummaryResponse(value: unknown): MeetingRecentItem | undefined {
  if (!value || typeof value !== "object") return undefined
  const id = readWireText(Reflect.get(value, "meeting_id") ?? Reflect.get(value, "meetingId"))
  const title = readWireText(Reflect.get(value, "title"))
  const status = readWireText(Reflect.get(value, "status"))
  const createdAt = readWireText(Reflect.get(value, "created_at") ?? Reflect.get(value, "createdAt"))
  const updatedAt = readWireText(Reflect.get(value, "updated_at") ?? Reflect.get(value, "updatedAt"))
  if (!id || !title || !status || !createdAt || !updatedAt) return undefined
  const sessionID = readWireText(Reflect.get(value, "session_id") ?? Reflect.get(value, "sessionId"))
  const elapsedMs = readWireNumber(Reflect.get(value, "elapsed_ms") ?? Reflect.get(value, "elapsedMs"))
  return {
    id,
    ...(sessionID ? { sessionID } : {}),
    title,
    status,
    createdAt,
    updatedAt,
    ...(elapsedMs !== undefined ? { elapsedMs } : {}),
  }
}

export function parseMeetingListResponse(value: unknown): MeetingRecentItem[] {
  if (!Array.isArray(value)) return []
  const items: MeetingRecentItem[] = []
  for (const entry of value) {
    const parsed = parseMeetingSummaryResponse(entry)
    if (parsed) items.push(parsed)
  }
  return items
}

export const MEETING_PREFERENCES_KEY = "ycoding.meeting.preferences"
export type MeetingSegmentView = MeetingIntelligence["segments"][number]

export function isMeetingJumpScreen(detail: number): boolean {
  return detail >= 23 && detail <= 27 || detail === 42 || detail === 47 || detail === 113 || detail === 114
}

export function isLiveTranslateSnapshot(snapshot: MeetingSnapshot): boolean {
  return textOf(snapshot.liveProvider) === "google" && textOf(snapshot.liveModel) === "gemini-4-live-translate"
}

export function readMeetingScreen(detail: number): MeetingScreen | undefined {
  switch (detail) {
    case 23: return "home"
    case 24: return "live"
    case 25: return "paused"
    case 26: return "ask"
    case 27: return "recap"
    case 42: return "sources"
    case 47: return "disconnected"
    case 57: return "settings"
    case 113: return "translation"
    case 114: return "empty"
    default: return undefined
  }
}

export function normalizeMeetingPreferences(raw: unknown): MeetingPreferences {
  if (!raw || typeof raw !== "object") return DEFAULT_MEETING_PREFERENCES
  const sourceVal: unknown = Reflect.get(raw, "source")
  const micVal: unknown = Reflect.get(raw, "includeMic")
  const langVal: unknown = Reflect.get(raw, "language")
  const followVal: unknown = Reflect.get(raw, "followLive")
  const source: MeetingSource = sourceVal === "system-audio" ? "system-audio" : "meet-tab"
  const includeMic = typeof micVal === "boolean" ? micVal : DEFAULT_MEETING_PREFERENCES.includeMic
  const language: MeetingLanguage = langVal === "th" ? "th" : "en"
  const followLive = typeof followVal === "boolean" ? followVal : DEFAULT_MEETING_PREFERENCES.followLive
  return { source, includeMic, language, followLive }
}

function parseJson(raw: string): unknown {
  try {
    return JSON.parse(raw)
  } catch {
    return undefined
  }
}

export function readMeetingPreferences(key: string = MEETING_PREFERENCES_KEY): MeetingPreferences {
  return readStored(browserStorage(), key, raw => normalizeMeetingPreferences(parseJson(raw))) ?? DEFAULT_MEETING_PREFERENCES
}

const [meetingPreferences, setMeetingPreferencesSignal] = createSignal(
  readMeetingPreferences(MEETING_PREFERENCES_KEY),
)

export { meetingPreferences }

export function refreshMeetingPreferences(): MeetingPreferences {
  const loaded = readMeetingPreferences(MEETING_PREFERENCES_KEY)
  setMeetingPreferencesSignal(loaded)
  return loaded
}

export function chooseMeetingPreferences(prefs: MeetingPreferences): boolean {
  const normalized = normalizeMeetingPreferences(prefs)
  setMeetingPreferencesSignal(normalized)
  return writeStored(browserStorage(), MEETING_PREFERENCES_KEY, JSON.stringify(normalized))
}

export function resetStoredMeetingPreferences(): boolean {
  return chooseMeetingPreferences(DEFAULT_MEETING_PREFERENCES)
}

export function writeMeetingPreferences(key: string, prefs: MeetingPreferences): void {
  const normalized = normalizeMeetingPreferences(prefs)
  if (key === MEETING_PREFERENCES_KEY) setMeetingPreferencesSignal(normalized)
  writeStored(browserStorage(), key, JSON.stringify(normalized))
}

export function resetMeetingPreferences(key: string = MEETING_PREFERENCES_KEY): MeetingPreferences {
  writeMeetingPreferences(key, DEFAULT_MEETING_PREFERENCES)
  return DEFAULT_MEETING_PREFERENCES
}

export function hasMeetingAudio(snapshot: MeetingSnapshot, notes?: MeetingIntelligence, beforeGap?: string) {
  if (isCaptureMeeting(snapshot)) return phaseOf(snapshot) === "listening" && captureStateOf(snapshot) === "flowing"
  if (textOf(snapshot.partialTranscript)?.trim()) return true
  if (!notes || textOf(notes.meetingId) !== textOf(snapshot.meetingId)) return false
  for (let index = notes.segments.length - 1; index >= 0; index--) {
    const segment = notes.segments[index]!
    const source = textOf(segment.source)
    if (source === "gap" || beforeGap && textOf(segment.id) === beforeGap) return false
    if ((source === "remote" || source === "microphone" || source === "system") && textOf(segment.text)?.trim()) return true
  }
  return false
}

export function isPausedSnapshot(snapshot: MeetingSnapshot): boolean {
  if (captureStateOf(snapshot) !== undefined) return captureStateOf(snapshot) === "paused"
  const reason = textOf(snapshot.reason)?.trim().toLowerCase()
  return reason === "paused"
}

export function isDisconnectedSnapshot(snapshot: MeetingSnapshot): boolean {
  if (captureStateOf(snapshot) !== undefined) return captureStateOf(snapshot) === "lost"
  const phase = phaseOf(snapshot)
  if (phase === "reconnecting") return true
  const reason = textOf(snapshot.reason)?.toLowerCase() ?? ""
  return reason.includes("disconnect") || reason.includes("interrupted") || reason.includes("track lost")
}

export function meetingPhaseKind(snapshot: MeetingSnapshot): "home" | "live" | "paused" | "lost" | "recap" {
  const phase = phaseOf(snapshot)
  if (phase === "idle" || canJoinMeeting(snapshot)) return "home"
  if (phase === "left" || phase === "denied" || phase === "failed") return "recap"
  if (isDisconnectedSnapshot(snapshot)) return "lost"
  if (isPausedSnapshot(snapshot)) return "paused"
  return "live"
}

export function formatElapsedClock(ms?: bigint | number): string {
  if (ms === undefined) return "00:00"
  const totalSeconds = Math.max(0, Math.floor(Number(ms) / 1000))
  const minutes = Math.floor(totalSeconds / 60)
  const seconds = totalSeconds % 60
  return `${String(minutes).padStart(2, "0")}:${String(seconds).padStart(2, "0")}`
}

export const formatMeetingWhen = (value: string, timeZone?: string) => {
  const time = new Date(value)
  return Number.isNaN(time.getTime()) ? value : new Intl.DateTimeFormat("en-US", { dateStyle: "medium", timeStyle: "short", hourCycle: "h23", timeZone }).format(time)
}

export const formatSegmentStamp = (ms?: bigint | number) => formatElapsedClock(ms)

export function describeSegmentSource(source?: string): string {
  switch (source) {
    case "remote": return "Remote / Meet tab"
    case "microphone": return "You / microphone"
    case "chat": return "Google Meet chat"
    case "system": return "System audio"
    case "gap": return "Connection"
    default: return "Audio source not recorded"
  }
}

export function filterMeetingSegments(
  segments: readonly MeetingSegmentView[],
  query: string,
  bookmarks: ReadonlySet<string>,
  onlyBookmarks: boolean,
): MeetingSegmentView[] {
  const needle = query.trim().toLowerCase()
  return segments.filter(segment => {
    const id = textOf(segment.id) ?? ""
    if (onlyBookmarks && !bookmarks.has(id)) return false
    if (!needle) return true
    const text = textOf(segment.text) ?? ""
    const source = describeSegmentSource(textOf(segment.source))
    const stamp = formatSegmentStamp(segment.startMs)
    return `${text} ${source} ${stamp} ${id}`.toLowerCase().includes(needle)
  })
}

export function buildMeetingExport(
  title: string,
  notes: MeetingIntelligence | undefined,
  kind: "summary" | "transcript",
): string {
  const heading = title.trim() || "Meeting"
  if (!notes) return `${heading}\n\nNo meeting notes captured.`
  if (kind === "transcript") {
    const lines = notes.segments.map(segment => {
      const stamp = segment.startMs !== undefined ? formatSegmentStamp(segment.startMs) : "--:--"
      const source = describeSegmentSource(textOf(segment.source))
      const text = textOf(segment.text) ?? ""
      return `${stamp}  ${source}  ${text}`
    })
    return `${heading}\n\n${lines.length ? lines.join("\n\n") : "No speech captured."}`
  }
  const sections: string[] = [heading]
  const summary = textOf(notes.summary)?.trim()
  sections.push(summary || "No summary reported.")
  if (notes.findings.length) {
    sections.push(`Decisions & findings\n${notes.findings.map(item => `- [${textOf(item.status) ?? "note"}] ${textOf(item.text) ?? ""}`).join("\n")}`)
  }
  if (notes.proposals.length) {
    sections.push(`Next steps\n${notes.proposals.map(item => `- [${textOf(item.status) ?? "pending"}] ${textOf(item.text) ?? ""}`).join("\n")}`)
  }
  const plan = textOf(notes.plan)?.trim()
  if (plan) sections.push(`Plan\n${plan}`)
  return sections.join("\n\n")
}

export function readStoredBookmarks(key: string): Set<string> {
  if (typeof window === "undefined" || !window.localStorage) return new Set()
  const raw = window.localStorage.getItem(key)
  if (!raw) return new Set()
  const parsed: unknown = (() => {
    try {
      return JSON.parse(raw)
    } catch {
      return undefined
    }
  })()
  if (!Array.isArray(parsed)) return new Set()
  return new Set(parsed.filter((entry): entry is string => typeof entry === "string"))
}

export function writeStoredBookmarks(key: string, bookmarks: ReadonlySet<string>): void {
  if (typeof window === "undefined" || !window.localStorage) return
  try {
    window.localStorage.setItem(key, JSON.stringify([...bookmarks]))
  } catch {
    return
  }
}

export const labelIssue = "Use only a saved profile name, live model name and voice. Keys and URLs aren't accepted."
type Work = { text: string; include_transcript: boolean }
type CaptureChoice = { capture_source: MeetingSource; include_mic: boolean }
const unsupportedCapture = "This runtime does not support host audio sharing. Update YCoding on the connected computer."
const missingCapture = "The connected computer did not confirm audio sharing. Check the meeting before trying again."
function captureChoice(source: MeetingSource, includeMic: boolean): CaptureChoice {
  if (!validSource(source) || typeof includeMic !== "boolean") throw new Error("Choose a valid audio source and microphone setting.")
  return { capture_source: source, include_mic: includeMic }
}
type Action = { operation: "meeting.prompt"; input: Work } | { operation: "meeting.join"; input: Join } |
  { operation: "meeting.control"; input: { action: MeetingControlAction } | { action: "mode"; mode: string } | ({ action: "capture" } & CaptureChoice) } |
  { operation: "meeting.speak"; input: { text: string; reviewed: true } } | { operation: "meeting.leave"; input?: undefined }

type RecordingClock = { readonly elapsed: number; readonly since?: number }

export function advanceRecordingClock(clock: RecordingClock | undefined, active: boolean, now: number): RecordingClock {
  const elapsed = (clock?.elapsed ?? 0) + (clock?.since === undefined ? 0 : Math.max(0, now - clock.since))
  return active ? { elapsed, since: now } : { elapsed }
}

type Room = {
  selection?: Pick<MeetingPreferences, "source" | "includeMic">
  hostOffer?: boolean
  audioUntil?: number
  clock?: RecordingClock
  beforeGap?: string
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

export function createMeetingScreenLoad(sources: ReadonlyArray<() => string | number | boolean | undefined>, load: () => void) {
  createEffect(on(createMemo(() => JSON.stringify(sources.map((source) => source()))), () => load()))
}

export function createMeetingWorkspace(link: Pick<RemoteLink, "request" | "hasMatchingContract">, connection: () => QueryScope | undefined) {
  const [room, setRoom] = createSignal<Room>()
  const timedRoom = (owner: Room, mode: "observe" | "suspend" | "update" = "update"): Room => {
    const snap = owner.snapshot
    const now = performance.now()
    const flowing = captureStateOf(snap) === "flowing"
    const audioUntil = mode !== "suspend" && flowing ? mode === "observe" ? now + audioFreshnessMs : owner.audioUntil : undefined
    const beforeGap = isPausedSnapshot(snap) || isDisconnectedSnapshot(snap)
      ? textOf(owner.notes?.segments.at(-1)?.id) ?? owner.beforeGap : owner.beforeGap
    const active = mode !== "suspend" && (!owner.hostOffer || flowing) && (!flowing || audioUntil !== undefined && audioUntil > now) && same(owner.scope, connection()) && phaseOf(snap) === "listening" &&
      !isPausedSnapshot(snap) && !isDisconnectedSnapshot(snap) && hasMeetingAudio(snap, owner.notes, beforeGap)
    const stopped = advanceRecordingClock(owner.clock, false, Math.min(now, owner.audioUntil ?? now))
    return { ...owner, beforeGap, audioUntil, clock: active ? { ...stopped, since: now } : stopped }
  }
  const [recent, setRecent] = createSignal<readonly MeetingRecentItem[]>([])
  const [recentError, setRecentError] = createSignal("")
  const [reopened, setReopened] = createSignal<ReopenedMeeting>()
  const [pending, setPending] = createSignal(false)
  const [pausing, setPausing] = createSignal(false)
  const [error, setError] = createSignal("")
  const [readError, setReadError] = createSignal("")
  const suspendAudio = (reason: string) => batch(() => {
    setReadError(reason)
    setRoom(current => current && timedRoom(current, "suspend"))
  })
  createEffect(on(createMemo(() => room()?.audioUntil), until => {
    if (until === undefined) return
    const timer = setTimeout(() => {
      if (room()?.audioUntil === until && !readError()) suspendAudio("Checking audio status on the connected computer…")
    }, Math.max(0, until - performance.now()))
    onCleanup(() => clearTimeout(timer))
  }))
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
  let renameEpoch = 0

  const request = async (scope: QueryScope, workspaceID: string, operation: string, input?: Record<string, unknown>, signal?: AbortSignal) => {
    if (!same(scope, connection())) throw new Error("Reconnect to check the meeting.")
    const result = await link.request(scope, operation, { workspaceID, input, signal })
    if (!same(scope, connection())) throw new Error("Connection changed. Check meeting status before trying again.")
    if (result.status !== "ok") throw new RequestFailure(describeOutcome(result, operation) + (result.status === "unknown" ? " Outcome unknown. Nothing was resent." : ""), result.status === "failed")
    return result.value
  }
  const matching = (scope: QueryScope) => link.hasMatchingContract?.(scope) ?? true
  const capabilities = async (scope: QueryScope, workspaceID: string) =>
    writeWireMessage(MeetingCapabilitiesSchema, await request(scope, workspaceID, "meeting.capabilities", matching(scope) ? { include_voice_routes: true } : undefined))
  const inspect = async (scope: QueryScope, workspaceID: string) => {
    const available = await capabilities(scope, workspaceID)
    const latest = available.enabled ? writeWireMessage(MeetingSnapshotSchema, await request(scope, workspaceID, "meeting.snapshot", matching(scope) ? { include_transcript_channels: true } : undefined)) : undefined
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
    return { scope, workspaceID, meetingID, sessionID, snapshot, hostOffer: captureStateOf(snapshot) !== undefined && !isAgentCapture(snapshot) }
  }
  const cancelRead = () => {
    const previous = reading
    reading = undefined
    previous?.abort.abort()
  }
  const bind = (target: Room, keepReopened = false) => {
    if (heldAgent(target.scope, target.workspaceID)) throw new Error("Retry the selected agent before opening this meeting.")
    if (room()?.scope.deviceID !== target.scope.deviceID || room()?.meetingID !== target.meetingID || room()?.sessionID !== target.sessionID || room()?.workspaceID !== target.workspaceID) {
      uncertain.clear()
      setHeldWork(undefined)
    }
    const owner = history()
    if (!keepReopened) {
      if (owner) owner.recap++
      setReopened(undefined)
    }
    renameEpoch++
    revision++
    cancelRead()
    setRoom(timedRoom(target, "observe"))
    setReadError("")
    return target.sessionID
  }
  const busy = async (run: () => Promise<void>) => {
    if (pending()) return false
    const owner = ++revision
    cancelRead()
    batch(() => { setPending(true); setError("") })
    return run().then(() => true, cause => {
      if (revision === owner || room()) setError(message(cause))
      return false
    }).finally(() => batch(() => {
      if (pausing() && !readError()) setRoom(current => current && timedRoom(current))
      setPausing(false)
      setPending(false)
    }))
  }
  const update = (owner: Room, scope: QueryScope, snapshot: MeetingSnapshot, joined = false) => {
    if (textOf(snapshot.meetingId) !== owner.meetingID || textOf(snapshot.sessionId) !== owner.sessionID) throw new Error("The meeting no longer matches this Session.")
    const current = room()
    if (!current || current.meetingID !== owner.meetingID || current.sessionID !== owner.sessionID || current.scope.deviceID !== scope.deviceID || !same(scope, connection())) return
    if (snapshot.revision < current.snapshot.revision) {
      if (!same(current.scope, scope)) throw new Error("Meeting status is older than the last confirmed snapshot.")
      return
    }
    const hostOffer = !joined && !isAgentCapture(snapshot) && !["joining", "waiting"].includes(phaseOf(snapshot)) && (current.hostOffer || captureStateOf(snapshot) !== undefined)
    const source = snapshotCaptureSource(snapshot)
    const includeMic = snapshotIncludeMic(snapshot)
    const selection = source && includeMic !== undefined ? { source, includeMic } : current.selection
    setRoom(timedRoom({ ...current, scope, snapshot, hostOffer, selection }, "observe"))
    setReadError(hostOffer && !captureStateOf(snapshot) && activeMeeting(snapshot) ? missingCapture : "")
  }
  const perform = async (action: Action) => {
    const owner = room()
    if (!owner || !same(owner.scope, connection())) throw new Error("Refresh the meeting before continuing.")
    const phase = phaseOf(owner.snapshot)
    if (readError() && action.operation !== "meeting.leave") throw new Error("Refresh the meeting before continuing.")
    const capture = captureStateOf(owner.snapshot)
    const control = action.operation === "meeting.control" ? action.input : undefined
    if (control?.action === "capture") {
      if (!matching(owner.scope)) throw new Error(unsupportedCapture)
      if (isAgentCapture(owner.snapshot) || !canJoinMeeting(owner.snapshot) && !(capture && (phase === "listening" || phase === "reconnecting"))) throw new Error("This meeting cannot switch audio sources.")
      if (capture && !canRetryCapture(capture) && snapshotCaptureSource(owner.snapshot) === control.capture_source && snapshotIncludeMic(owner.snapshot) === control.include_mic) throw new Error("That source is already selected.")
    } else if (isAgentCapture(owner.snapshot) && action.operation !== "meeting.leave") {
      const allowed = phase === "reconnecting" ? ["retry"] : phase === "ready" || phase === "listening" ? ["pause", "resume"] : []
      if (!control || !allowed.includes(control.action)) throw new Error("This control is not available for the current capture.")
    } else if (capture !== undefined && action.operation !== "meeting.leave" && action.operation !== "meeting.join") {
      const allowed = canRetryCapture(capture) ? "retry" : capture === "paused" ? "resume" : capture === "flowing" || capture === "silent" ? "pause" : undefined
      if (!allowed || control?.action !== allowed) throw new Error("This control is not available for the current capture.")
    }
    if (control && control.action !== "capture" && (!activeMeeting(owner.snapshot) || phase === "leaving" || control.action === "mode" && !validMode(control.mode))) throw new Error("Check the participant and mode before changing audio.")
    if (action.operation === "meeting.control") {
      const paused = isPausedSnapshot(owner.snapshot)
      if (action.input.action === "pause" && paused || action.input.action === "resume" && !paused || action.input.action === "unmute" && paused)
        throw new Error("Check the current recording state before changing audio.")
      setPausing(action.input.action === "pause")
    }
    if (action.operation === "meeting.prompt") {
      const held = heldWork()
      if (!action.input.text.trim() || action.input.text.length > 16384) throw new Error("Enter a private request of up to 16,384 characters.")
      if (held && (held.text !== action.input.text || held.include_transcript !== action.input.include_transcript)) throw new Error("Check the private Session and retry or discard the previous request first.")
      setHeldWork({ ...action.input })
    }
    if (action.operation === "meeting.join" && (!canJoinMeeting(owner.snapshot) || !validJoin(action.input))) throw new Error("Check the Google Meet link or code and participation mode.")
    if (action.operation === "meeting.speak" && (action.input.text.length > 2000 || !canSpeak(owner.snapshot) || !action.input.reviewed || !action.input.text.trim())) throw new Error("Review the speech and check the participant audio.")
    const input = control?.action === "capture" ? { action: "capture", ...captureChoice(control.capture_source, control.include_mic) }
      : action.operation === "meeting.prompt" ? { text: action.input.text, include_transcript: action.input.include_transcript } : action.input
    const interrupt = capture === "flowing" && (control?.action === "capture" || control?.action === "pause" || action.operation === "meeting.leave")
    if (interrupt || pausing()) setRoom(timedRoom(owner, "suspend"))
    let snapshot: MeetingSnapshot
    try {
      snapshot = await mutate(owner.scope, owner.workspaceID, action.operation, { meeting_id: owner.meetingID, ...input })
    } catch (cause) {
      if (interrupt && room()?.meetingID === owner.meetingID) suspendAudio("Check the current meeting before continuing.")
      if (action.operation === "meeting.prompt" && cause instanceof RequestFailure && cause.definitive) {
        uncertain.delete("meeting.prompt")
        setHeldWork(undefined)
      }
      throw cause
    }
    update(owner, owner.scope, snapshot, action.operation === "meeting.join")
    if ((control?.action === "capture" || control?.action === "retry" && owner.hostOffer) && !captureStateOf(snapshot)) throw new Error(missingCapture)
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
    const value = await request(scope, workspaceID, "meeting.snapshot", { meeting_id: hold.meetingID, ...(matching(scope) ? { include_transcript_channels: true } : {}) })
    const target = identify(scope, workspaceID, writeWireMessage(MeetingSnapshotSchema, value))
    await switchAgent(target, hold)
    open(bind(target))
  })
  const start = (scope: QueryScope, workspaceID: string, setup: MeetingSetup, agent: string, join: Join | undefined, open: (id: string) => void, selection?: Room["selection"]) => busy(async () => {
    const bound = room()
    if (bound?.scope.deviceID === scope.deviceID && bound.workspaceID === workspaceID && (activeMeeting(bound.snapshot) || phaseOf(bound.snapshot) === "ready")) throw new Error("Return to the current meeting before starting another recording.")
    if (heldAgent(scope, workspaceID)) throw new Error("Retry the selected agent on the existing private Session.")
    if (![setup.live_provider, setup.live_model, setup.live_profile, setup.voice].every(value => value === undefined || validLabel(value))) throw new Error(labelIssue)
    if (join && !validJoin(join)) throw new Error("Check the Google Meet link or code and participation mode.")
    const offer = !join && selection ? captureChoice(selection.source, selection.includeMic) : undefined
    if (offer && !matching(scope)) throw new Error(unsupportedCapture)
    const snapshot = await mutate(scope, workspaceID, "meeting.start", offer ?? setup)
    const target = identify(scope, workspaceID, snapshot)
    if (agent) {
      const hold = { deviceID: scope.deviceID, workspaceID, meetingID: target.meetingID, sessionID: target.sessionID, agent }
      setHolds(items => [...items, hold])
      await switchAgent(target, hold)
    }
    open(bind({ ...target, selection, hostOffer: !!offer || target.hostOffer }))
    if (offer && !captureStateOf(snapshot)) throw new Error(missingCapture)
    if (join) await perform({ operation: "meeting.join", input: join })
  })
  const readRoom = (notes: boolean, known?: MeetingSnapshot) => {
    const owner = room()
    const scope = connection()
    if (!owner || !scope || scope.deviceID !== owner.scope.deviceID || pending()) return Promise.resolve()
    const changedCapture = known && known.revision > owner.snapshot.revision && (isCaptureMeeting(known) || isCaptureMeeting(owner.snapshot))
    if (!changedCapture && reading?.revision === revision && same(reading.scope, scope)) {
      reading.notes ||= notes
      return reading.result
    }
    cancelRead()
    const abort = new AbortController()
    const read: RoomRead = { scope, revision, notes, abort, result: Promise.resolve() }
    reading = read
    const ownsRead = () => reading === read && read.revision === revision && same(scope, connection())
    const input = { meeting_id: owner.meetingID, ...(matching(scope) ? { include_transcript_channels: true } : {}) }
    const ended = (owner.hostOffer || isCaptureMeeting(owner.snapshot)) && phaseOf(owner.snapshot) === "left"
    const next = known ?? (ended ? owner.snapshot : undefined)
    const status = next ? Promise.resolve(next) : request(scope, owner.workspaceID, "meeting.snapshot", input, abort.signal).then(result => writeWireMessage(MeetingSnapshotSchema, result))
    read.result = status.then(async snapshot => {
      if (!ownsRead()) return
      update(owner, scope, snapshot)
      const current = room()
      if (!read.notes || !ownsRead() || !current || snapshot.revision < current.snapshot.revision) return
      const value = await request(scope, owner.workspaceID, "meeting.intelligence", input, abort.signal)
      if (!ownsRead()) return
      const intelligence = writeWireMessage(MeetingIntelligenceSchema, value)
      if (textOf(intelligence.meetingId) !== owner.meetingID) throw new Error("The notes belong to another meeting.")
      setRoom(previous => {
        if (!previous || previous.meetingID !== owner.meetingID || previous.sessionID !== owner.sessionID || previous.scope.deviceID !== scope.deviceID) return previous
        const prior = previous.notes?.meetingId && textOf(previous.notes.meetingId) === textOf(intelligence.meetingId) ? previous.notes.segments : undefined
        const segments = prior ? intelligence.segments.map(segment => {
          if (textOf(segment.originalText) || textOf(segment.translatedText) || textOf(segment.targetLanguage) || textOf(segment.provider) || textOf(segment.model)) return segment
          const old = prior.find(item => textOf(item.id) === textOf(segment.id) && textOf(item.source) === textOf(segment.source))
          return old ? {
            ...segment,
            originalText: old.originalText,
            translatedText: old.translatedText,
            targetLanguage: old.targetLanguage,
            provider: old.provider,
            model: old.model,
          } : segment
        }) : intelligence.segments
        return timedRoom({ ...previous, notes: prior ? { ...intelligence, segments } : intelligence }, readError() ? "suspend" : "update")
      })
    }).catch(cause => {
      if (!ownsRead()) return
      suspendAudio(message(cause))
    }).finally(() => { if (reading === read) reading = undefined })
    return read.result
  }
  const [history, setHistory] = createSignal<{ scope: QueryScope; workspaceID: string; list: number; recap: number }>()
  const selectHistory = (scope: QueryScope, workspaceID: string) => {
    const prior = history()
    if (prior && same(scope, prior.scope) && prior.workspaceID === workspaceID) return prior
    const next = { scope, workspaceID, list: 0, recap: 0 }
    setHistory(next)
    setRecent([])
    setReopened(undefined)
    setRecentError("")
    return next
  }
  const listRecent = async (scope: QueryScope, workspaceID: string, search = "", limit = 50): Promise<MeetingRecentItem[]> => {
    if (!same(scope, connection())) return []
    const owner = selectHistory(scope, workspaceID)
    const ticket = ++owner.list
    const current = () => history() === owner && owner.list === ticket && same(scope, connection())
    try {
      const value = await request(scope, workspaceID, "meeting.list", {
        ...(search.trim() ? { search: search.trim() } : {}),
        limit: Math.max(1, Math.min(100, Math.floor(limit))),
      })
      if (!current()) return []
      const items = parseMeetingListResponse(value)
      setRecent(items)
      setRecentError("")
      return items
    } catch (cause) {
      if (current()) setRecentError(message(cause))
      return []
    }
  }
  const openRecent = async (scope: QueryScope, workspaceID: string, item: MeetingRecentItem): Promise<boolean> => {
    if (!same(scope, connection())) return false
    const owner = selectHistory(scope, workspaceID)
    const ticket = ++owner.recap
    const current = () => history() === owner && owner.recap === ticket && same(scope, connection())
    try {
      const value = await request(scope, workspaceID, "meeting.intelligence", { meeting_id: item.id, ...(matching(scope) ? { include_transcript_channels: true } : {}) })
      const intelligence = writeWireMessage(MeetingIntelligenceSchema, value)
      if (textOf(intelligence.meetingId) !== item.id) throw new Error("The notes belong to another meeting.")
      if (!current()) return false
      setReopened({ scope, workspaceID, item, notes: intelligence })
      setRecentError("")
      return true
    } catch (cause) {
      if (current()) setRecentError(message(cause))
      return false
    }
  }
  const rename = async (scope: QueryScope, workspaceID: string, meetingID: string, title: string): Promise<MeetingRecentItem | undefined> => {
    const trimmed = title.trim()
    if (!trimmed) {
      setError("Meeting title must not be empty.")
      return undefined
    }
    if (!same(scope, connection())) return undefined
    const owner = history()
    const epoch = renameEpoch
    const stillOwned = () => epoch === renameEpoch && owner === history() && same(scope, connection())
    try {
      const value = await request(scope, workspaceID, "meeting.rename", {
        meeting_id: meetingID,
        request_id: crypto.randomUUID(),
        title: trimmed,
      })
      const summary = parseMeetingSummaryResponse(value)
      if (!summary || summary.id !== meetingID) throw new Error("Unexpected meeting rename response.")
      if (!stillOwned()) return summary
      setError("")
      setRecent(items => items.map(item => item.id === summary.id ? summary : item))
      setReopened(prev => prev && prev.item.id === summary.id && prev.workspaceID === workspaceID && same(scope, prev.scope) ? { ...prev, item: summary } : prev)
      setRoom(prev => prev && prev.workspaceID === workspaceID && same(scope, prev.scope) && prev.meetingID === summary.id ? { ...prev, snapshot: { ...prev.snapshot, title: encodeLossless(summary.title) } } : prev)
      return summary
    } catch (cause) {
      if (stillOwned()) setError(message(cause))
      return undefined
    }
  }
  const refresh = (notes = false) => readRoom(notes)
  const follow = async (scope: QueryScope, workspaceID: string, signal?: AbortSignal) => {
    if (pending() || !same(scope, connection()) || signal?.aborted) return
    const owner = revision
    const latest = await request(scope, workspaceID, "meeting.snapshot", matching(scope) ? { include_transcript_channels: true } : undefined, signal)
      .then(value => writeWireMessage(MeetingSnapshotSchema, value))
      .catch(cause => {
        const current = room()
        if (owner === revision && !pending() && !signal?.aborted && current && current.workspaceID === workspaceID && same(current.scope, scope) && same(scope, connection()) && captureStateOf(current.snapshot) === "flowing") suspendAudio(message(cause))
        return undefined
      })
    if (!latest || owner !== revision || pending() || !same(scope, connection()) || signal?.aborted) return
    const bound = room()
    const here = bound?.scope.deviceID === scope.deviceID && bound.workspaceID === workspaceID ? bound : undefined
    const meetingID = textOf(latest.meetingId)
    const sessionID = textOf(latest.sessionId)
    if (here && here.meetingID === meetingID) {
      const changed = latest.revision !== here.snapshot.revision || !same(scope, here.scope) || !!readError()
      if (changed || activeMeeting(here.snapshot)) {
        const pendingOffer = here.hostOffer && canJoinMeeting(latest)
        await readRoom(changed || !pendingOffer || !here.notes, latest)
      }
      return
    }
    if (here && (phaseOf(latest) === "idle" || isCaptureMeeting(here.snapshot) && ["left", "failed", "denied"].includes(phaseOf(latest)))) {
      if (activeMeeting(here.snapshot)) {
        cancelRead()
        await readRoom(true, { ...here.snapshot, phase: encodeLossless("left"), captureState: undefined, muted: false, reason: undefined, partialTranscript: undefined })
      } else if (isCaptureMeeting(here.snapshot) && (readError() || !same(scope, here.scope))) await readRoom(true)
      return
    }
    if (!meetingID || !sessionID || !isSessionID(sessionID) || bound && !here && activeMeeting(bound.snapshot) || heldWork() || heldAgent(scope, workspaceID)) return
    bind(identify(scope, workspaceID, latest), true)
    await readRoom(true, latest)
  }
  return {
    room, recent, recentError, reopened, listRecent, openRecent, rename, follow,
    selectAudio: (meetingID: string, selection: NonNullable<Room["selection"]>) => {
      setRoom(current => current?.meetingID === meetingID && phaseOf(current.snapshot) === "ready" && !isCaptureMeeting(current.snapshot)
        ? { ...current, selection } : current)
    },
    historyMatches: (scope: QueryScope, workspaceID: string) => {
      const owner = history()
      return owner?.workspaceID === workspaceID && same(scope, owner.scope)
    },
    clearReopened: () => {
      const owner = history()
      if (owner) owner.recap++
      setReopened(undefined)
    },
    heldWork, discardWork, capabilities, inspect, start, pending, pausing, error, readError, refresh, heldAgent, retryAgent,
    resume: (scope: QueryScope, workspaceID: string, snapshot: MeetingSnapshot, open: (id: string) => void) => busy(async () => { open(bind(identify(scope, workspaceID, snapshot))) }),
    act: (action: Action) => busy(() => perform(action)),
    verified: () => {
      const current = room()
      return !!current && same(current.scope, connection()) && !readError() && (captureStateOf(current.snapshot) !== "flowing" || current.audioUntil !== undefined && current.audioUntil > performance.now())
    },
    clear: () => { setHistory(undefined); renameEpoch++; revision++; cancelRead(); uncertain.clear(); setHeldWork(undefined); setRoom(undefined); setRecent([]); setRecentError(""); setReopened(undefined); setHolds([]); setError(""); setReadError("") },
  }
}

export type MeetingWorkspace = ReturnType<typeof createMeetingWorkspace>
