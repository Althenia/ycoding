import { outputIssue, outputUnavailable } from "./voice-output"
import type { VoiceOptions } from "@ycoding-ai/remote"
import type { projectOf } from "./coordination"
import type { SessionInfoView } from "./store"

export function voiceScope(session: Pick<SessionInfoView, "id" | "parentID" | "archived" | "scope"> | undefined, project: ReturnType<typeof projectOf>) {
  if (!session || session.parentID !== undefined || session.archived || session.scope === "standalone") return undefined
  if (!project) return "root"
  return project.role === "master" && project.detail.active && project.detail.master.sessionID === session.id ? project.detail.id : undefined
}

export type VoiceChoice = "geminiLive" | "openaiRealtime"
export type VoiceSelection = Pick<VoiceOptions, "voice" | "persona" | "locale" | "speedPercent" | "profile" | "routeToken">

export type VoiceSessionState =
  | { readonly kind: "idle" | "permission" | "connecting" }
  | { readonly kind: "live"; readonly muted: boolean; readonly playing: boolean; readonly thinking: boolean }
  | { readonly kind: "error"; readonly message: string }

export type VoiceSessionEvent =
  | { readonly kind: "audio"; readonly outputID: string; readonly pcm: Uint8Array }
  | { readonly kind: "speechStarted" | "end" }
  | { readonly kind: "thinking" | "listening" }
  | { readonly kind: "error"; readonly message: string }

type VoiceAudio = {
  readonly close: () => void
  readonly setMuted: (muted: boolean) => void
  readonly play: (id: string, pcm: Uint8Array) => void
  readonly interrupt: () => { readonly outputID: string; readonly playedSamples: number } | undefined
}

type VoiceStream = {
  readonly listen?: () => void
  readonly sendAudio: (pcm: Uint8Array) => boolean
  readonly setMuted: (muted: boolean) => boolean
  readonly interrupt: (outputID: string, playedSamples: number) => boolean
  readonly stop: () => void
}

type VoiceAttempt = {
  readonly abort: AbortController
  readonly interrupted: Set<string>
  audio?: VoiceAudio
  stream?: VoiceStream
  speechFrames: number
}

type Options = {
  readonly openAudio: (events: {
    readonly frame: (pcm: Uint8Array) => void
    readonly lost: (reason?: "output") => void
    readonly playback: (outputID: string | undefined) => void
  }, signal: AbortSignal) => Promise<VoiceAudio>
  readonly openStream: (input: VoiceSelection & { readonly sessionID: string; readonly provider: VoiceChoice; readonly clientEpoch: string },
    receive: (event: VoiceSessionEvent) => void, signal: AbortSignal) => Promise<VoiceStream>
  readonly epoch?: () => string
  readonly onState: (state: VoiceSessionState) => void
  readonly streamError?: (cause: unknown) => string | undefined
  readonly refuse?: (provider: VoiceChoice, selection: VoiceSelection, sessionID: string, signal: AbortSignal) => string | undefined | Promise<string | undefined>
}

function audibleInput(pcm: Uint8Array): boolean {
  if (pcm.length !== 960) return false
  const view = new DataView(pcm.buffer, pcm.byteOffset, pcm.byteLength)
  let energy = 0
  for (let offset = 0; offset < pcm.byteLength; offset += 2) energy += (view.getInt16(offset, true) / 32768) ** 2
  return energy >= 480 * 0.04 ** 2
}

function audioSetupMessage(cause: unknown) {
  const issue = outputIssue(cause)
  if (issue) return issue
  const name = cause instanceof Error || cause instanceof DOMException ? cause.name : undefined
  if (name === "NotAllowedError" || name === "SecurityError") return "Microphone permission was denied. Allow it in your browser, then try again."
  if (name === "NotReadableError") return "The microphone could not start. Check Sound input settings and close other recording apps, then try again."
  if (name === "AudioProcessorError") return "The browser could not load voice processing. Reload this page over HTTPS and try again."
  if (name === "NotSupportedError") return outputUnavailable
  if (name === "NotFoundError") return "No microphone was found. Connect one, then try again."
  return "Cannot open the microphone. Check your device, then try again."
}

export function playVoiceTransitionCue(
  kind: VoiceSessionState["kind"],
  previous: VoiceSessionState["kind"] | undefined,
  cue: "glass" | "felt" | "off",
  play: (cue: "glass" | "felt" | "off", moment: "listen" | "done") => void,
): void {
  if (cue === "off" || previous === undefined) return
  if (kind === "live" && previous === "connecting") play(cue, "listen")
  if (kind === "idle" && previous === "live") play(cue, "done")
}

export function createVoiceSession(options: Options) {
  let state: VoiceSessionState = { kind: "idle" }
  let active: VoiceAttempt | undefined
  const update = (next: VoiceSessionState) => { state = next; options.onState(next) }
  const finish = (next: VoiceSessionState) => {
    const previous = active
    active = undefined
    previous?.audio?.close()
    previous?.stream?.stop()
    previous?.abort.abort()
    update(next)
  }
  const failed = (attempt: VoiceAttempt, message: string) => {
    if (active === attempt) finish({ kind: "error", message })
  }
  const connectionLost = "Voice connection ended. Start voice chat again to reconnect."
  const interrupt = () => {
    const attempt = active
    if (!attempt?.stream || state.kind !== "live") return
    const cursor = attempt.audio?.interrupt()
    if (!cursor || attempt.interrupted.has(cursor.outputID)) return
    if (attempt.interrupted.size === 64) attempt.interrupted.delete(attempt.interrupted.values().next().value!)
    attempt.interrupted.add(cursor.outputID)
    if (state.playing) update({ ...state, playing: false })
    if (!attempt.stream.interrupt(cursor.outputID, cursor.playedSamples)) failed(attempt, connectionLost)
  }
  return {
    state: () => state,
    async start(sessionID: string, provider: VoiceChoice, selection: VoiceSelection = {}) {
      if (active) return
      const attempt: VoiceAttempt = { abort: new AbortController(), interrupted: new Set(), speechFrames: 0 }
      active = attempt
      const signal = attempt.abort.signal
      const check = options.refuse?.(provider, selection, sessionID, signal)
      if (check instanceof Promise) update({ kind: "connecting" })
      const refusal = check instanceof Promise ? await check.catch(() => "Voice could not be checked. Try again.") : check
      if (active !== attempt) return
      if (refusal !== undefined) { finish({ kind: "error", message: refusal }); return }
      const clientEpoch = options.epoch?.() ?? crypto.randomUUID()
      update({ kind: "permission" })
      const audio = await options.openAudio({
        frame: (pcm) => {
          if (active !== attempt || state.kind !== "live" || state.muted) return
          attempt.speechFrames = state.playing && audibleInput(pcm) ? attempt.speechFrames + 1 : 0
          if (attempt.speechFrames >= 3) { attempt.speechFrames = 0; interrupt() }
          if (active === attempt && attempt.stream?.sendAudio(pcm) === false) failed(attempt, connectionLost)
        },
        lost: reason => failed(attempt, reason === "output" ? outputUnavailable : "Microphone access was lost. Check your device or permission, then start again."),
        playback: (id) => {
          if (id !== undefined && attempt.interrupted.has(id)) return
          if (active !== attempt || state.kind !== "live") return
          const playing = id !== undefined
          if (state.playing !== playing || (playing && state.thinking)) {
            attempt.speechFrames = 0
            update({ ...state, playing, thinking: !playing && state.thinking })
          }
        },
      }, signal).catch((cause: unknown) => { failed(attempt, audioSetupMessage(cause)); return undefined })
      if (!audio) return
      if (active !== attempt) { audio.close(); return }
      attempt.audio = audio
      update({ kind: "connecting" })
      const stream = await options.openStream({ sessionID, provider, clientEpoch, ...selection }, (event) => {
        if (active !== attempt) return
        if (event.kind === "error") { failed(attempt, event.message); return }
        if (event.kind === "end") { failed(attempt, connectionLost); return }
        if (event.kind === "audio" && !attempt.interrupted.has(event.outputID)) audio.play(event.outputID, event.pcm)
        if ((event.kind === "thinking" || event.kind === "listening") && state.kind === "live") update({ ...state, thinking: event.kind === "thinking" })
        if (event.kind === "speechStarted" && state.kind === "live" && !state.muted) interrupt()
      }, signal).catch((cause: unknown) => { failed(attempt, options.streamError?.(cause) ?? "Could not start voice on this machine. Check the connection and provider, then try again."); return undefined })
      if (!stream) return
      if (active !== attempt) { stream.stop(); return }
      attempt.stream = stream
      update({ kind: "live", muted: false, playing: false, thinking: false })
      stream.listen?.()
    },
    mute(muted: boolean) {
      const attempt = active
      if (!attempt?.stream || state.kind !== "live" || state.muted === muted) return
      update({ ...state, muted })
      attempt.speechFrames = 0
      attempt.audio?.setMuted(muted)
      if (!attempt.stream.setMuted(muted)) failed(attempt, connectionLost)
    },
    interrupt,
    stop: () => finish({ kind: "idle" }),
  }
}
